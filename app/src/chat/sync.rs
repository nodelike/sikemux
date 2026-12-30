use std::collections::{HashMap, HashSet};

use gpui_kit::{App, SharedString};
use gpui_transcript::{Change, Row};
use sikemux_view::chat::{ChatHead, ChatMessage, ChatPage, ChatView, RestoredPart, ToolDetail};

use super::changes::Changed;
use super::{rows, Chat, ChatRow, ComposeStage, Sent};
use crate::core::{Ask, ChatAsk, ChatAttached, ChatNews};

const PAGE_TURNS: u32 = 20;
const HELD_TURNS: usize = 40;
const SLACK_TURNS: usize = 20;
const HELD_AROUND: usize = 150;
const SLACK_ROWS: usize = 50;
const HELD_ROWS: usize = 400;
const SUBAGENT_ROWS: usize = 40;

impl Chat {
    /// The core no longer holds this chat, so nothing in it runs any more.
    fn stopped(&mut self, cx: &mut App) {
        let Some(head) = self.state.as_mut() else {
            return;
        };
        self.head_moved |= head.running;
        head.running = false;
        (head.live_work, head.activity) = (None, None);
        self.follow_head(cx);
    }

    fn attached(&mut self, agent: &str, attachment: ChatAttached, cx: &mut App) -> Option<ChatAsk> {
        if let ChatAttached::Missing = attachment {
            self.stopped(cx);
            if self.detached {
                let feed = self.mark.as_ref()?.feed.clone();
                return Some(ChatAsk::Latest {
                    agent: agent.to_owned(),
                    feed,
                });
            }
            self.mark = None;
            return None;
        }
        (self.detached, self.newer_after, self.asked_later) = (false, None, false);
        match attachment {
            ChatAttached::Live { view, mark } => {
                match view {
                    Ok(view) => self.show(*view, cx),
                    Err(error) => eprintln!("sikemux: the core's chat view does not read: {error}"),
                }
                self.mark = Some(mark);
            }
            ChatAttached::Resumed { changes, mark } => match changes {
                Ok(changes) => {
                    self.apply_all(changes, cx);
                    self.follow_activity(cx);
                    self.mark = Some(mark);
                }
                Err(error) => {
                    eprintln!("sikemux: the core's chat changes do not read: {error}");
                    self.mark = None;
                    return Some(ChatAsk::Attach {
                        agent: agent.to_owned(),
                        since: None,
                    });
                }
            },
            ChatAttached::Missing => {}
        }
        None
    }

    fn changed(&mut self, seq: u64, changes: Result<Vec<Changed>, String>, cx: &mut App) -> bool {
        let changes = match changes {
            Ok(changes) => changes,
            Err(error) => {
                eprintln!("sikemux: the core's chat changes do not read: {error}");
                return self.mark.is_some() && !self.detached;
            }
        };
        if self.detached {
            let changes = changes
                .into_iter()
                .filter(|change| matches!(change, Changed::Head { .. } | Changed::View { .. }));
            self.apply_all(changes.collect(), cx);
            return false;
        }
        let Some(mark) = self.mark.as_mut() else {
            return false;
        };
        if seq <= mark.seq {
            return false;
        }
        let follows = changes.first().and_then(Changed::follows);
        if seq != mark.seq + 1 && follows != Some(mark.seq) {
            return true;
        }
        mark.seq = seq;
        self.apply_all(changes, cx);
        false
    }

    fn show(&mut self, view: ChatView, cx: &mut App) {
        let mut subagents = rows_by_session(view.subagents);
        if let Some(opened) = &self.subagent {
            let rows = subagents.remove(&opened.session).unwrap_or_default();
            opened.push(Change::Reset(rows), cx);
        }
        self.reader.update(cx, |reading, cx| {
            reading.subagents = subagents;
            cx.notify();
        });
        self.state = Some(view.head);
        self.head_moved = true;
        self.resuming = false;
        self.older_before = view.older_before;
        self.asked_earlier = false;
        (self.detached, self.newer_after, self.asked_later) = (false, None, false);
        self.follow_head(cx);
        let rows = self.of_ask(view.rows);
        self.transcript.update(cx, |transcript, cx| {
            transcript.push(Change::Reset(rows), cx)
        });
    }

    fn detail(&mut self, tool: String, detail: ToolDetail, cx: &mut App) {
        self.reader.update(cx, |reading, cx| {
            reading.tools.held(tool, detail);
            cx.notify();
        });
    }

    pub(super) fn left_out(&mut self, message: String, parts: Vec<RestoredPart>, cx: &mut App) {
        self.transcript.update(cx, |transcript, cx| {
            transcript.push(
                Change::Update(
                    message.into(),
                    Box::new(move |row| row.set_restored(&parts)),
                ),
                cx,
            );
            transcript.list().remeasure();
        });
    }

    fn wanted_left_out(&self, cx: &App) -> Vec<String> {
        let opened = &self.reader.read(cx).opened;
        if opened.is_empty() {
            return Vec::new();
        }
        self.transcript
            .read(cx)
            .rows()
            .iter()
            .filter(|row| {
                !row.message.left_out.is_empty()
                    && row.restored.is_empty()
                    && opened.contains(&rows::left_out_key(row))
            })
            .map(|row| row.id().to_owned())
            .collect()
    }

    pub fn hear(&mut self, agent: &str, news: ChatNews, cx: &mut App) {
        let ask = |chat: &Self, ask: ChatAsk| chat.target.ask(Ask::Chat(ask));
        match news {
            ChatNews::Attached(attachment) | ChatNews::Arrived(attachment) => {
                self.move_failed = false;
                self.clear_transient_refusal();
                if let Some(next) = self.attached(agent, attachment, cx) {
                    ask(self, next);
                }
            }
            ChatNews::AttachFailed => {
                self.mark = None;
                self.stopped(cx);
            }
            ChatNews::Taken(attachment) => {
                self.clear_transient_refusal();
                if let Some(composing) = self.composer.as_mut() {
                    if matches!(composing.stage, ComposeStage::Sent(_)) {
                        composing.stage = ComposeStage::Writing;
                    }
                }
                if attachment.is_some() {
                    self.move_failed = false;
                }
                if let Some(next) = attachment.and_then(|it| self.attached(agent, it, cx)) {
                    ask(self, next);
                }
            }
            ChatNews::Changes { seq, changes } => {
                if self.changed(seq, changes, cx) {
                    let since = self.mark.clone();
                    ask(
                        self,
                        ChatAsk::Attach {
                            agent: agent.to_owned(),
                            since,
                        },
                    );
                }
                for tool in self.wanted() {
                    ask(
                        self,
                        ChatAsk::Detail {
                            agent: agent.to_owned(),
                            tool,
                        },
                    );
                }
                for message in self.wanted_left_out(cx) {
                    ask(
                        self,
                        ChatAsk::LeftOut {
                            agent: agent.to_owned(),
                            message,
                        },
                    );
                }
            }
            ChatNews::Page(page) => {
                self.page(page, cx);
                if let Some(next) = self.more_of_ask(agent) {
                    ask(self, next);
                }
            }
            ChatNews::Later(page) => {
                if let Some(next) = self.later_page(agent, page, cx) {
                    ask(self, next);
                }
            }
            ChatNews::Around(page) => self.around_page(page, cx),
            ChatNews::Latest(page) => {
                self.latest_page(page, cx);
                if let Some(next) = self.more_of_ask(agent) {
                    ask(self, next);
                }
            }
            ChatNews::Found { .. } => {}
            ChatNews::Detail { tool, detail } => self.detail(tool, detail, cx),
            ChatNews::LeftOut { message, parts } => self.left_out(message, parts, cx),
            ChatNews::Replied {
                request,
                error,
                transient,
            } => self.replied(&request, error, transient),
            ChatNews::TaskStopped {
                task,
                error,
                transient,
            } => self.task_stopped(&task, error, transient),
            ChatNews::MoveFailed { error } => self.move_failed(error),
            ChatNews::ModeSettled { .. } => {}
            ChatNews::Refused {
                error,
                text,
                transient,
            } => {
                if let Some(composing) = self.composer.as_mut() {
                    composing.set_refusal(error, transient);
                    let held = match std::mem::take(&mut composing.stage) {
                        ComposeStage::Sent(sent) if sent.content.text().trim() == text => {
                            Some(sent)
                        }
                        _ => None,
                    };
                    if let Some(held) = held {
                        composing.stage = ComposeStage::Returned(held);
                    } else if !text.is_empty() {
                        composing.stage = ComposeStage::Returned(Sent {
                            content: text.into(),
                            attachments: Vec::new(),
                            context: Vec::new(),
                            tracked_context: HashMap::new(),
                        });
                    }
                }
                self.head_moved = true;
            }
        }
    }

    pub fn earlier(&mut self, agent: &str) -> Option<ChatAsk> {
        let (before, mark) = (self.older_before?, self.mark.as_ref()?);
        if self.asked_earlier {
            return None;
        }
        self.asked_earlier = true;
        Some(ChatAsk::History {
            agent: agent.to_owned(),
            feed: mark.feed.clone(),
            before,
            turns: PAGE_TURNS,
        })
    }

    fn page(&mut self, page: Option<ChatPage>, cx: &mut App) {
        self.asked_earlier = false;
        let Some(page) = page else {
            return;
        };
        self.older_before = page.older_before.filter(|_| !self.before_ask(&page.rows));
        self.reader.update(cx, |reading, cx| {
            for (session, rows) in rows_by_session(page.subagents) {
                reading.subagents.entry(session).or_insert(rows);
            }
            cx.notify();
        });
        let rows = self.of_ask(page.rows);
        self.transcript.update(cx, |transcript, cx| {
            transcript.push(Change::Prepend(rows), cx)
        });
    }

    pub fn show_latest(&mut self, agent: &str, cx: &mut App) -> Option<ChatAsk> {
        if self.detached {
            return Some(ChatAsk::Attach {
                agent: agent.to_owned(),
                since: None,
            });
        }
        self.transcript
            .update(cx, |transcript, cx| transcript.to_latest(cx));
        None
    }

    pub fn later(&mut self, agent: &str) -> Option<ChatAsk> {
        if !self.detached || self.asked_later {
            return None;
        }
        self.asked_later = true;
        Some(match (self.newer_after, self.mark.as_ref()) {
            (Some(after), Some(mark)) => ChatAsk::Later {
                agent: agent.to_owned(),
                feed: mark.feed.clone(),
                after,
            },
            _ => ChatAsk::Attach {
                agent: agent.to_owned(),
                since: self.mark.clone(),
            },
        })
    }

    fn later_page(&mut self, agent: &str, page: ChatPage, cx: &mut App) -> Option<ChatAsk> {
        self.asked_later = false;
        let newer_after = page.newer_after;
        self.newer_after = newer_after;
        let rows = self.of_ask(page.rows);
        self.transcript.update(cx, |transcript, cx| {
            transcript.push(Change::Append(rows), cx)
        });
        newer_after.is_none().then(|| ChatAsk::Attach {
            agent: agent.to_owned(),
            since: self.mark.clone(),
        })
    }

    pub(super) fn around_page(&mut self, page: ChatPage, cx: &mut App) {
        self.older_before = page.older_before;
        self.newer_after = page.newer_after;
        (self.detached, self.asked_earlier, self.asked_later) = (true, false, false);
        self.follow_activity(cx);
        let rows = self.of_ask(page.rows);
        self.transcript.update(cx, |transcript, cx| {
            transcript.push(Change::Place(rows), cx)
        });
    }

    fn latest_page(&mut self, page: ChatPage, cx: &mut App) {
        self.older_before = page.older_before.filter(|_| !self.before_ask(&page.rows));
        (self.detached, self.newer_after) = (false, None);
        (self.asked_earlier, self.asked_later) = (false, false);
        self.follow_activity(cx);
        let rows = self.of_ask(page.rows);
        self.transcript.update(cx, |transcript, cx| {
            transcript.push(Change::Reset(rows), cx);
            transcript.to_latest(cx);
        });
    }

    pub fn trim(&mut self, cx: &mut App) {
        let transcript = self.transcript.read(cx);
        let rows = transcript.rows();
        // Folded rows draw nothing, so any number of them can be in view.
        let Some(drawn) = transcript.drawn() else {
            return;
        };
        // An older page on its way joins the first row held, so that row has to stay.
        let trims_top = !self.asked_earlier;
        let mut drops = Vec::new();
        let mut kept = 0..rows.len();
        if transcript.away() {
            let top = drawn.start;
            let from = (trims_top && top > HELD_AROUND + SLACK_ROWS)
                .then(|| rows.get(top - HELD_AROUND))
                .flatten();
            if let Some(from) = from {
                if let Some(event) = from.first_event() {
                    self.older_before = Some(event);
                    drops.push(Change::DropBefore(from.id().to_owned().into()));
                    kept.start = top - HELD_AROUND;
                }
            }
            let end = drawn.end.max(top + 2 * HELD_AROUND);
            let edge = (rows.len() > end + SLACK_ROWS)
                .then(|| rows.get(end - 1..=end))
                .flatten();
            if let Some([last, cut]) = edge {
                if let Some(event) = last.first_event() {
                    (self.newer_after, self.detached) = (Some(event), true);
                    drops.push(Change::DropFrom(cut.id().to_owned().into()));
                    kept.end = end;
                }
            }
        } else {
            let turns: Vec<usize> = (rows.iter().enumerate())
                .filter(|(_, row)| row.opens_turn())
                .map(|(ix, _)| ix)
                .collect();
            let by_turns = (turns.len() > HELD_TURNS + SLACK_TURNS)
                .then(|| turns.get(turns.len() - HELD_TURNS).copied())
                .flatten();
            let by_rows = (rows.len() > HELD_ROWS + SLACK_ROWS).then(|| rows.len() - HELD_ROWS);
            let cut = by_turns
                .max(by_rows)
                .map(|at| at.min(drawn.start))
                .filter(|at| trims_top && *at > 0)
                .and_then(|at| Some((at, rows.get(at)?)));
            if let Some((at, row)) = cut {
                if let Some(event) = row.first_event() {
                    self.older_before = Some(event);
                    drops.push(Change::DropBefore(row.id().to_owned().into()));
                    kept.start = at;
                }
            }
        }
        if drops.is_empty() {
            return;
        }
        #[cfg(feature = "counts")]
        gpui_transcript::counts::add(&gpui_transcript::counts::TRIMS, 1);
        let held: HashSet<&str> = (rows.get(kept).unwrap_or_default().iter())
            .map(|row| row.id())
            .collect();
        self.looks.borrow().pictures.borrow_mut().retain_rows(&held);
        let streamed: Vec<String> = (self.reader.read(cx).streamed.iter())
            .filter(|row| held.contains(row.as_str()))
            .cloned()
            .collect();
        self.reader.update(cx, |reading, _| {
            reading.streamed = streamed.into_iter().collect();
        });
        // The rows let go may hold where the running work starts.
        self.follow_activity(cx);
        self.transcript
            .update(cx, |transcript, cx| transcript.extend(drops, cx));
    }

    fn apply_all(&mut self, changes: Vec<Changed>, cx: &mut App) {
        let mut rows = Vec::new();
        for change in changes {
            match change {
                Changed::Head { set, .. } => {
                    let head = self.state.get_or_insert_with(ChatHead::default);
                    for field in set {
                        field(head);
                    }
                    self.head_moved = true;
                    self.resuming = false;
                    self.follow_head(cx);
                }
                Changed::View { view } => {
                    self.transcript
                        .update(cx, |transcript, cx| transcript.extend(rows.drain(..), cx));
                    self.show(*view, cx);
                }
                Changed::Row {
                    row,
                    within: Some(session),
                } => {
                    if let Some(opened) = self.subagent_open(&session) {
                        opened.push(Change::Put(ChatRow::new(row)), cx);
                        continue;
                    }
                    self.reader.update(cx, |reading, cx| {
                        let held = reading.subagents.entry(session).or_default();
                        match held.iter_mut().find(|held| held.message.id == row.id) {
                            Some(held) => *held = ChatRow::new(row),
                            None => held.push(ChatRow::new(row)),
                        }
                        if held.len() > SUBAGENT_ROWS + SLACK_ROWS {
                            held.drain(..held.len() - SUBAGENT_ROWS);
                        }
                        cx.notify();
                    });
                }
                Changed::Row { row, within: None } => match self.shows(&row) {
                    true => rows.extend(self.of_ask(vec![row]).into_iter().map(Change::Put)),
                    false => self.outside = true,
                },
                Changed::Part { row, part, within } => {
                    self.wanted.extend(self.reader.read(cx).tools.stale(&part));
                    self.update(&mut rows, row, within, move |held| held.put_part(part), cx)
                }
                Changed::Text {
                    row,
                    part,
                    text,
                    md,
                    within,
                } => {
                    if within.is_none() && !self.reader.read(cx).streamed.contains(&row) {
                        self.reader.update(cx, |reading, _| {
                            reading.streamed.insert(row.clone());
                        });
                    }
                    self.update(
                        &mut rows,
                        row,
                        within,
                        move |held| held.write(&part, &text, md.as_ref()),
                        cx,
                    )
                }
                Changed::Set {
                    row,
                    set,
                    docs,
                    within,
                } => self.update(&mut rows, row, within, move |held| held.set(set, docs), cx),
                Changed::Keep { rows: kept } => rows.push(Change::Keep(
                    kept.into_iter().map(SharedString::from).collect(),
                )),
                Changed::Drop { from } => rows.push(Change::DropFrom(from.into())),
            }
        }
        self.transcript
            .update(cx, |transcript, cx| transcript.extend(rows, cx));
    }

    fn update(
        &mut self,
        rows: &mut Vec<Change<ChatRow>>,
        row: String,
        within: Option<String>,
        change: impl FnOnce(&mut ChatRow) + 'static,
        cx: &mut App,
    ) {
        if let Some(opened) = within
            .as_deref()
            .and_then(|session| self.subagent_open(session))
        {
            return opened.push(Change::Update(row.into(), Box::new(change)), cx);
        }
        match within {
            Some(session) => self.reader.update(cx, |reading, cx| {
                let held = reading
                    .subagents
                    .get_mut(&session)
                    .and_then(|held| held.iter_mut().find(|held| held.message.id == row));
                if let Some(held) = held {
                    change(held);
                    cx.notify();
                }
            }),
            None => rows.push(Change::Update(row.into(), Box::new(change))),
        }
    }
}

fn rows_by_session(
    subagents: impl IntoIterator<Item = (String, Vec<ChatMessage>)>,
) -> HashMap<String, Vec<ChatRow>> {
    subagents
        .into_iter()
        .map(|(session, rows)| (session, rows.into_iter().map(ChatRow::new).collect()))
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use gpui_kit::{px, size, AppContext, Entity, VisualTestContext};
    use serde_json::json;
    use sikemux_view::chat::{
        ChatActivity, ChatCapabilities, ChatConnection, ChatHead, ChatLiveWork, ChatPage,
    };
    use sikemux_view::device::DeviceView;
    use sikemux_view::layout::{Layout, Pane, PaneKind, ProjectLayout, Tab};
    use sikemux_view::prefs::Motion;
    use sikemux_wire::protocol::{ChatAttachment, ChatMark};
    use tokio::sync::mpsc;

    use crate::core::{Ask, ChatAsk, ChatAttached, ChatNews, Link, Update};
    use crate::hosts::Place;
    use crate::workbench::Workbench;

    pub(crate) fn settle(window: &mut VisualTestContext) {
        for _ in 0..4 {
            window.update(|window, _| window.refresh());
            window.run_until_parked();
        }
    }

    /// A window on the chat of `worker-1`, with both ends of its line to the core.
    pub(crate) fn chatting(
        cx: &mut gpui::TestAppContext,
    ) -> (
        Entity<Workbench>,
        mpsc::UnboundedSender<Update>,
        mpsc::UnboundedReceiver<Ask>,
        &mut VisualTestContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(cx);
            crate::chat::install(cx);
        });
        let (updates, from_core) = mpsc::unbounded_channel();
        let (asks, asked) = mpsc::unbounded_channel();
        let link = Link {
            updates: from_core,
            asks: asks.into(),
        };
        let mut made = None;
        let (_, window) = cx.add_window_view(|window, cx| {
            let bench = cx.new(|cx| Workbench::new(link, window, cx));
            made = Some(bench.clone());
            gpui_kit::base::Root::new(bench, window, cx)
        });
        let bench: Entity<Workbench> = made.expect("workbench");
        window.update(|window, _| window.activate_window());
        window.simulate_resize(size(px(1200.), px(800.)));

        let mut workspace = sikemux_view::workspace::Workspace::default();
        workspace.projects.push(
            serde_json::from_value(json!({
                "id": "p1",
                "name": "sikemux",
                "path": "/tmp/sikemux",
                "createdAt": 1,
            }))
            .expect("project"),
        );
        workspace.agents.push(
            serde_json::from_value(json!({
                "id": "worker-1",
                "project": "p1",
                "provider": "claude",
                "title": "Worker",
                "cwd": "/tmp/sikemux",
                "permissionMode": "auto",
                "createdAt": 1,
            }))
            .expect("agent"),
        );
        let mut layout = Layout {
            active_project: Some("p1".into()),
            ..Layout::default()
        };
        layout.projects.insert(
            "p1".into(),
            ProjectLayout {
                active: Some("t1".into()),
                tabs: vec![Tab {
                    id: "t1".into(),
                    title: None,
                    pane: Pane::View {
                        id: "v1".into(),
                        kind: PaneKind::Agent,
                        target: "worker-1".into(),
                    },
                    preview: false,
                }],
            },
        );
        let mut inbox = sikemux_view::inbox::Inbox::default();
        inbox.agents.push(
            serde_json::from_value(json!({
                "agentId": "worker-1",
                "cli": "claude",
                "title": "Worker",
                "status": "idle",
                "group": "idle",
                "label": "Idle",
                "unread": false,
                "subagents": 0,
                "tasks": 0,
                "busy": false,
                "failed": false,
                "background": false,
                "activeAt": null,
                "face": null,
                "project": "p1",
            }))
            .expect("inbox agent"),
        );
        let view = DeviceView {
            workspace,
            sessions: Vec::new(),
            chats: Vec::new(),
            attentions: Vec::new(),
            recent: Vec::new(),
            inbox,
            calls: Vec::new(),
            now: Vec::new(),
            pins: Vec::new(),
            layout: Box::new(layout),
            account: None,
            face_style: Default::default(),
            load: None,
            alerts: Vec::new(),
            updates: None,
            chief_targets: Vec::new(),
            host_kind: Default::default(),
            attention: None,
            swarm_safety: None,
            shed: None,
            voice_call: None,
            thoughts_need_you: 0,
            org_creation: Default::default(),
        };
        updates
            .send(Update::View(Place::This, Box::new(view)))
            .expect("send view");
        settle(window);
        (bench, updates, asked, window)
    }

    #[gpui::test]
    fn steer_refusal_restores_draft_and_attach_failure_clears_stale_running(
        cx: &mut gpui::TestAppContext,
    ) {
        let (bench, updates, mut asked, window) = chatting(cx);

        let head = ChatHead {
            connection: ChatConnection::Ready,
            running: true,
            capabilities: ChatCapabilities {
                steering: true,
                ..ChatCapabilities::default()
            },
            ..ChatHead::default()
        };
        let chat_view = json!({
            "head": head,
            "rows": [],
            "subagents": {},
            "olderBefore": null,
        });
        updates
            .send(Update::Connected("test".into()))
            .expect("connected");
        updates
            .send(Update::Chat(
                "worker-1".into(),
                ChatNews::Attached(ChatAttached::from_wire(ChatAttachment::Live {
                    view: chat_view,
                    mark: ChatMark {
                        feed: "f1".into(),
                        seq: 1,
                    },
                })),
            ))
            .expect("attached");
        settle(window);
        while asked.try_recv().is_ok() {}

        // 1. Typing and sending while steering is active emits ChatAsk::Steer (tracked, not fire-and-forget).
        window.update(|window, cx| {
            bench.update(cx, |bench, cx| {
                let draft = bench.composing("worker-1").expect("composer").draft.clone();
                draft.update(cx, |draft, cx| draft.set_value("ping worker", window, cx));
                bench.send("worker-1", false, window, cx);
            });
        });
        settle(window);

        let mut saw_steer = false;
        while let Ok(ask) = asked.try_recv() {
            if let Ask::Chat(ChatAsk::Steer {
                agent,
                message: Some(message),
                ..
            }) = ask
            {
                assert_eq!(agent, "worker-1");
                assert_eq!(message.text, "ping worker");
                saw_steer = true;
            }
        }
        assert!(saw_steer, "expected tracked Ask::Chat(ChatAsk::Steer)");

        // 2. When core refuses the steer, the refusal is surfaced and the draft is restored.
        updates
            .send(Update::Chat(
                "worker-1".into(),
                ChatNews::Refused {
                    error: "The chat is not running".into(),
                    text: "ping worker".into(),
                    transient: false,
                },
            ))
            .expect("send refused");
        settle(window);

        window.update(|_, cx| {
            let bench = bench.read(cx);
            let composing = bench.composing("worker-1").expect("composer");
            assert_eq!(
                composing.refusal.as_deref(),
                Some("The chat is not running")
            );
            assert_eq!(composing.draft.read(cx).value().as_ref(), "ping worker");
        });

        // 3. AttachFailed clears stale mark and stale head.running so the next send prompts with attach: true.
        updates
            .send(Update::Chat("worker-1".into(), ChatNews::AttachFailed))
            .expect("send attach failed");
        settle(window);
        while asked.try_recv().is_ok() {}

        window.update(|_, cx| {
            let chat = bench.read(cx).chats.open.get("worker-1").expect("chat");
            assert!(chat.mark.is_none());
            assert!(!chat.running());
        });

        window.update(|window, cx| {
            bench.update(cx, |bench, cx| {
                bench.send("worker-1", false, window, cx);
            });
        });
        settle(window);

        let mut saw_prompt_attach = false;
        while let Ok(ask) = asked.try_recv() {
            if let Ask::Chat(ChatAsk::Prompt {
                agent,
                text,
                attach,
                ..
            }) = ask
            {
                assert_eq!(agent, "worker-1");
                assert_eq!(text, "ping worker");
                assert!(attach);
                saw_prompt_attach = true;
            }
        }
        assert!(
            saw_prompt_attach,
            "expected ChatAsk::Prompt with attach: true after AttachFailed"
        );
    }

    #[gpui::test]
    fn transient_disconnect_refusal_clears_on_reconnect_while_core_refusal_persists(
        cx: &mut gpui::TestAppContext,
    ) {
        let (bench, updates, _asked, window) = chatting(cx);

        updates
            .send(Update::Connected("test".into()))
            .expect("connected");
        settle(window);

        // 1. A transport disconnect refusal surfaces above the composer and clears once core reconnects.
        updates
            .send(Update::Chat(
                "worker-1".into(),
                ChatNews::Refused {
                    error: "the connection to the Sikemux core closed".into(),
                    text: "retry me".into(),
                    transient: true,
                },
            ))
            .expect("send transient refusal");
        settle(window);

        window.update(|_, cx| {
            let composing = bench.read(cx).composing("worker-1").expect("composer");
            assert_eq!(
                composing.refusal.as_deref(),
                Some("the connection to the Sikemux core closed")
            );
            assert!(composing.refusal_transient);
            assert_eq!(composing.draft.read(cx).value().as_ref(), "retry me");
        });

        updates
            .send(Update::Connected("test".into()))
            .expect("reconnected");
        settle(window);

        window.update(|_, cx| {
            let composing = bench.read(cx).composing("worker-1").expect("composer");
            assert_eq!(composing.refusal.as_deref(), None);
            assert!(!composing.refusal_transient);
        });

        // 2. A transient refusal from TaskStopped also clears when ChatNews::Attached arrives.
        updates
            .send(Update::Chat(
                "worker-1".into(),
                ChatNews::TaskStopped {
                    task: "task-1".into(),
                    error: Some("the connection to the Sikemux core closed".into()),
                    transient: true,
                },
            ))
            .expect("send transient task stop error");
        settle(window);

        window.update(|_, cx| {
            let composing = bench.read(cx).composing("worker-1").expect("composer");
            assert_eq!(
                composing.refusal.as_deref(),
                Some("the connection to the Sikemux core closed")
            );
        });

        updates
            .send(Update::Chat(
                "worker-1".into(),
                ChatNews::Attached(ChatAttached::from_wire(ChatAttachment::Live {
                    view: json!({
                        "head": ChatHead::default(),
                        "rows": [],
                        "subagents": {},
                        "olderBefore": null,
                    }),
                    mark: ChatMark {
                        feed: "f1".into(),
                        seq: 2,
                    },
                })),
            ))
            .expect("send attached");
        settle(window);

        window.update(|_, cx| {
            let composing = bench.read(cx).composing("worker-1").expect("composer");
            assert_eq!(composing.refusal.as_deref(), None);
            assert!(!composing.refusal_transient);
        });

        // 3. A non-transient refusal from core persists across reconnect so the person still sees why it failed.
        updates
            .send(Update::Chat(
                "worker-1".into(),
                ChatNews::Refused {
                    error: "The chat is not running".into(),
                    text: "ping".into(),
                    transient: false,
                },
            ))
            .expect("send permanent refusal");
        settle(window);

        updates
            .send(Update::Connected("test".into()))
            .expect("reconnected again");
        settle(window);

        window.update(|_, cx| {
            let composing = bench.read(cx).composing("worker-1").expect("composer");
            assert_eq!(
                composing.refusal.as_deref(),
                Some("The chat is not running")
            );
            assert!(!composing.refusal_transient);
        });
    }

    /// Row `at` of one long running turn, whose work is thoughts but for a line the agent wrote
    /// every `writes` rows, which stays out of the fold.
    fn worked(at: u64, writes: u64) -> serde_json::Value {
        let (kind, text) = match at.is_multiple_of(writes) {
            true => ("text", "Reading on."),
            false => ("thought", "Hm."),
        };
        row(
            at,
            json!({ "kind": kind, "id": format!("p{at}"), "text": text }),
        )
    }

    fn row(at: u64, part: serde_json::Value) -> serde_json::Value {
        json!({ "id": format!("m{at}"), "role": "assistant", "parts": [part], "fromEvent": at })
    }

    /// Row `at` of that turn once `whole` rows of it are there: the core has folded the work before
    /// the last line the agent wrote.
    fn held(at: u64, writes: u64, whole: u64) -> serde_json::Value {
        let mut row = worked(at, writes);
        let line = at / writes * writes;
        if at != line && line + writes < whole {
            row["fold"] = json!({
                "id": format!("m{}", line + 1), "last": format!("m{}", line + writes - 1),
                "from": 1, "shown": [], "calls": 0, "thought": true,
            });
        }
        row
    }

    /// Opens the chat on the last `latest` of `whole` rows of that turn.
    fn open_long_turn(
        updates: &mpsc::UnboundedSender<Update>,
        whole: u64,
        latest: u64,
        writes: u64,
        window: &mut VisualTestContext,
    ) {
        updates
            .send(Update::Connected("test".into()))
            .expect("connected");
        let from = whole - latest;
        let rows = (from..whole).map(|at| held(at, writes, whole)).collect();
        let work = live_work((whole - 1) / writes * writes + 1, whole - 1);
        attach(
            updates,
            Some(work),
            rows,
            (from > 0).then_some(from),
            window,
        );
    }

    fn live_work(from: u64, last: u64) -> ChatLiveWork {
        ChatLiveWork {
            from: format!("m{from}"),
            last: format!("m{last}"),
            began: None,
            peek: None,
            calls: 0,
        }
    }

    /// Hands the chat `rows`, as the core does when it attaches.
    fn attach(
        updates: &mpsc::UnboundedSender<Update>,
        work: Option<ChatLiveWork>,
        rows: Vec<serde_json::Value>,
        older_before: Option<u64>,
        window: &mut VisualTestContext,
    ) {
        let head = ChatHead {
            connection: ChatConnection::Ready,
            running: work.is_some(),
            activity: work.is_some().then_some(ChatActivity::Thinking),
            live_work: work,
            ..ChatHead::default()
        };
        updates
            .send(Update::Chat(
                "worker-1".into(),
                ChatNews::Attached(ChatAttached::from_wire(ChatAttachment::Live {
                    view: json!({
                        "head": head,
                        "rows": rows,
                        "subagents": {},
                        "olderBefore": older_before,
                    }),
                    mark: ChatMark {
                        feed: "f1".into(),
                        seq: 1,
                    },
                })),
            ))
            .expect("attached");
        settle(window);
    }

    /// Answers each ask for older rows as the core would, and says how many came.
    fn answer_older(
        updates: &mpsc::UnboundedSender<Update>,
        asked: &mut mpsc::UnboundedReceiver<Ask>,
        writes: u64,
        most: usize,
        window: &mut VisualTestContext,
    ) -> usize {
        let mut answered = 0;
        while answered < most {
            let Ok(ask) = asked.try_recv() else { break };
            let Ask::Chat(ChatAsk::History { before, .. }) = ask else {
                continue;
            };
            let from = before.saturating_sub(15);
            let page = serde_json::from_value(json!({
                "rows": (from..before).map(|at| held(at, writes, 3000)).collect::<Vec<_>>(),
                "olderBefore": (from > 0).then_some(from),
            }))
            .expect("page");
            updates
                .send(Update::Chat("worker-1".into(), ChatNews::Page(Some(page))))
                .expect("page sent");
            settle(window);
            answered += 1;
        }
        answered
    }

    fn scroll_up(by: f32, window: &mut VisualTestContext) {
        window.simulate_event(gpui_kit::ScrollEvent {
            position: gpui_kit::point(px(700.), px(300.)),
            delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(by))),
            ..Default::default()
        });
        settle(window);
    }

    #[gpui::test]
    fn a_long_folded_turn_loads_older_rows_until_it_scrolls(cx: &mut gpui::TestAppContext) {
        let (bench, updates, mut asked, window) = chatting(cx);
        open_long_turn(&updates, 3000, 185, 20, window);
        for _ in 0..12 {
            scroll_up(200., window);
            answer_older(&updates, &mut asked, 20, 2, window);
        }
        window.update(|_, cx| {
            let chat = bench.read(cx).chats.open.get("worker-1").expect("chat");
            let transcript = chat.transcript.read(cx);
            assert!(transcript.list().max_offset_for_scrollbar().y > px(100.));
            let held: Vec<u64> = (transcript.rows().iter())
                .filter_map(|row| row.message.from_event)
                .collect();
            assert!(
                held.windows(2).all(|pair| pair[0] + 1 == pair[1]),
                "older rows join with none missing"
            );
        });
    }

    #[gpui::test]
    fn opened_work_stays_open_while_older_rows_load(cx: &mut gpui::TestAppContext) {
        let (bench, updates, mut asked, window) = chatting(cx);
        open_long_turn(&updates, 3000, 20, 3000, window);
        let reader = window.update(|_, cx| {
            let chat = bench.read(cx).chats.open.get("worker-1").expect("chat");
            chat.reader.clone()
        });
        reader.update(window, |reading, cx| {
            reading.live_open = true;
            cx.notify();
        });
        settle(window);
        let first = reader.read_with(window, |reading, _| reading.live_work.clone());
        assert!(answer_older(&updates, &mut asked, 3000, 2, window) > 0);
        reader.read_with(window, |reading, _| {
            assert_ne!(reading.live_work, first);
            assert!(reading.live_open);
        });

        let asks = json!({
            "id": "asked",
            "role": "user",
            "parts": [{ "kind": "text", "id": "said", "text": "And now this." }],
            "fromEvent": 3000,
        });
        let changes = json!([
            { "op": "row", "row": asks },
            { "op": "row", "row": worked(3001, 3000) },
            { "op": "head", "set": { "liveWork": live_work(3001, 3001) } },
        ]);
        updates
            .send(Update::Chat(
                "worker-1".into(),
                ChatNews::Changes {
                    seq: 2,
                    changes: crate::chat::changes::read(changes),
                },
            ))
            .expect("changed");
        settle(window);
        reader.read_with(window, |reading, _| {
            assert_eq!(reading.live_work.as_deref(), Some("m3001"));
            assert!(!reading.live_open, "the next message's work starts folded");
        });
    }

    /// The first row the running work's line heads, and how many rows the draw folds behind it.
    fn live_rows(bench: &Entity<Workbench>, window: &mut VisualTestContext) -> (bool, usize) {
        settle(window);
        window.update(|_, cx| {
            let chat = bench.read(cx).chats.open.get("worker-1").expect("chat");
            let reading = chat.reader.read(cx);
            let rows = chat.transcript.read(cx).rows();
            let from = (reading.live_rows.as_ref())
                .and_then(|work| crate::chat::rows::live_from(rows, work));
            let folded = from.map_or(0, |from| rows.len() - from);
            (reading.live_work.is_some(), folded)
        })
    }

    fn thought(at: u64) -> serde_json::Value {
        worked(at, u64::MAX)
    }

    #[gpui::test]
    fn work_whose_start_is_not_held_never_heads_other_rows(cx: &mut gpui::TestAppContext) {
        let (bench, updates, _asked, window) = chatting(cx);
        updates
            .send(Update::Connected("test".into()))
            .expect("connected");
        let work = || Some(live_work(100, 120));

        attach(
            &updates,
            work(),
            (110..=120).map(thought).collect(),
            Some(110),
            window,
        );
        assert_eq!(live_rows(&bench, window), (true, 11), "its start is above");

        attach(
            &updates,
            work(),
            (110..=120).map(thought).collect(),
            None,
            window,
        );
        assert_eq!(live_rows(&bench, window), (false, 0), "nothing is above");

        let past_text = (105..=120).map(|at| worked(at, 110)).collect();
        attach(&updates, work(), past_text, Some(105), window);
        assert_eq!(
            live_rows(&bench, window),
            (false, 0),
            "a reply is in between"
        );

        attach(
            &updates,
            work(),
            (110..=120).map(thought).collect(),
            Some(110),
            window,
        );
        let around: ChatPage = serde_json::from_value(json!({
            "rows": (10..20).map(thought).collect::<Vec<_>>(),
            "olderBefore": 10,
            "newerAfter": 19,
        }))
        .expect("page");
        updates
            .send(Update::Chat("worker-1".into(), ChatNews::Around(around)))
            .expect("around");
        assert_eq!(
            live_rows(&bench, window),
            (false, 0),
            "older rows shown alone"
        );
        let changes = json!([{ "op": "head", "set": { "liveWork": live_work(100, 121) } }]);
        updates
            .send(Update::Chat(
                "worker-1".into(),
                ChatNews::Changes {
                    seq: 2,
                    changes: crate::chat::changes::read(changes),
                },
            ))
            .expect("changed");
        assert_eq!(
            live_rows(&bench, window),
            (false, 0),
            "and as the work goes on"
        );
    }

    #[gpui::test]
    fn an_ask_shown_alone_heads_only_its_own_work(cx: &mut gpui::TestAppContext) {
        let (bench, updates, _asked, window) = chatting(cx);
        updates
            .send(Update::Connected("test".into()))
            .expect("connected");
        let work = || Some(live_work(100, 120));
        bench.update(window, |bench, _| {
            let chat = bench.chats.open.get_mut("worker-1").expect("chat");
            chat.narrow(
                "worker-1",
                Some(crate::chat::narrowed::Narrowed {
                    id: 7,
                    at: 1,
                    title: "An ask".into(),
                }),
            );
        });
        let of_ask = |mine: std::ops::Range<u64>| {
            (mine.start..=120)
                .map(|at| {
                    let mut row = thought(at);
                    row["ask"] = json!(if mine.contains(&at) { 7 } else { 8 });
                    row
                })
                .collect::<Vec<_>>()
        };
        attach(&updates, work(), of_ask(110..115), Some(110), window);
        assert_eq!(live_rows(&bench, window), (false, 0), "another ask's work");
        attach(&updates, work(), of_ask(110..121), Some(110), window);
        assert_eq!(live_rows(&bench, window), (true, 11), "its own work");
    }

    #[gpui::test]
    fn a_chat_the_core_lets_go_stops_working(cx: &mut gpui::TestAppContext) {
        let (bench, updates, _asked, window) = chatting(cx);
        updates
            .send(Update::Connected("test".into()))
            .expect("connected");
        for (lost, how) in [
            (ChatNews::AttachFailed, "a failed attach"),
            (ChatNews::Attached(ChatAttached::Missing), "a missing chat"),
        ] {
            let rows = (0..3).map(thought).collect();
            attach(&updates, Some(live_work(0, 2)), rows, None, window);
            assert_eq!(live_rows(&bench, window), (true, 3));
            updates
                .send(Update::Chat("worker-1".into(), lost))
                .expect("lost");
            assert_eq!(live_rows(&bench, window), (false, 0), "{how}");
            window.update(|_, cx| {
                let chat = bench.read(cx).chats.open.get("worker-1").expect("chat");
                assert!(
                    !chat.running() && !chat.reader.read(cx).running.get(),
                    "{how}"
                );
                assert!(chat.activity().is_none(), "{how}");
            });
        }
    }

    /// How many calls the transcript draws.
    fn calls_drawn(window: &mut VisualTestContext) -> usize {
        settle(window);
        window.update(|window, _| {
            let mut calls: Vec<String> = (gpui_base::test_support::snapshots(window).iter())
                .filter(|element| element.visible())
                .filter_map(|element| Some(element.path().last()?.to_string()))
                .filter(|id| id.starts_with("trace-call:"))
                .collect();
            calls.sort();
            calls.dedup();
            calls.len()
        })
    }

    #[gpui::test]
    fn failed_calls_stay_inside_a_shut_fold(cx: &mut gpui::TestAppContext) {
        let (bench, updates, _asked, window) = chatting(cx);
        window.update(|_, cx| crate::motion::set_motion(Motion::Off, cx));
        updates
            .send(Update::Connected("test".into()))
            .expect("connected");
        let failed = |at: u64| {
            let id = format!("p{at}");
            row(
                at,
                json!({
                    "kind": "tool",
                    "id": id,
                    "tool": {
                        "toolCallId": id,
                        "title": "read",
                        "status": "failed",
                        "row": { "action": "read", "target": "a.rs", "family": "files" },
                    },
                    "failure": "No such file",
                }),
            )
        };
        let rows = vec![failed(0), worked(1, 2), failed(2)];
        attach(&updates, Some(live_work(0, 2)), rows.clone(), None, window);
        let reader = window.update(|_, cx| {
            let chat = bench.read(cx).chats.open.get("worker-1").expect("chat");
            chat.reader.clone()
        });
        assert_eq!(calls_drawn(window), 0, "a running turn's shut fold");
        reader.update(window, |reading, cx| {
            reading.live_open = true;
            cx.notify();
        });
        assert_eq!(calls_drawn(window), 2, "a running turn's open fold");

        let fold = json!({
            "id": "m0", "last": "m2", "from": 1, "shown": [], "calls": 2, "thought": false,
        });
        let folded = (rows.into_iter())
            .map(|mut row| {
                row["fold"] = fold.clone();
                row
            })
            .collect();
        attach(&updates, None, folded, None, window);
        assert_eq!(calls_drawn(window), 0, "a finished turn's shut fold");
        reader.update(window, |reading, cx| {
            reading.opened.insert("m0".into());
            cx.notify();
        });
        assert_eq!(calls_drawn(window), 2, "a finished turn's open fold");
    }

    #[gpui::test]
    fn completed_zero_tool_thinking_turn_and_cut_off_thinking_fold_shut_with_chevron(
        cx: &mut gpui::TestAppContext,
    ) {
        let (bench, updates, _asked, window) = chatting(cx);
        window.update(|_, cx| crate::motion::set_motion(Motion::Off, cx));
        updates
            .send(Update::Connected("test".into()))
            .expect("connected");

        let has_toggle = |window: &mut VisualTestContext, id: &str| {
            settle(window);
            window.update(|window, _| {
                gpui_base::test_support::snapshots(window)
                    .iter()
                    .filter(|element| element.visible())
                    .filter_map(|element| Some(element.path().last()?.to_string()))
                    .any(|found| found == id)
            })
        };
        let has_more_clamp = |window: &mut VisualTestContext| {
            settle(window);
            window.update(|window, _| {
                gpui_base::test_support::snapshots(window)
                    .iter()
                    .filter(|element| element.visible())
                    .filter_map(|element| Some(element.path().last()?.to_string()))
                    .any(|found| found.starts_with("trace-more:"))
            })
        };
        let scroll_max = |bench: &Entity<Workbench>, window: &mut VisualTestContext| {
            settle(window);
            window.update(|_, cx| {
                let chat = bench.read(cx).chats.open.get("worker-1").expect("chat");
                chat.transcript.read(cx).list().max_offset_for_scrollbar().y
            })
        };

        let thoughts: Vec<serde_json::Value> = (0..25)
            .map(|i| {
                json!({
                    "kind": "thought",
                    "id": format!("th-{i}"),
                    "text": format!(
                        "Step {i}: Target validation shows successful execution on CIQ-1655 and CIQ-1656. Scheduled triggers remain pending for the upcoming verification window."
                    ),
                })
            })
            .collect();

        // 1. Cut-off thinking run (mid-turn steer, thought: true, shown: []):
        // must render a chevron fold toggle (`work:m1`) and keep all thinking shut until opened.
        let cut_rows = vec![
            json!({
                "id": "m0",
                "role": "user",
                "parts": [{ "kind": "text", "id": "u0", "text": "fix that shit." }],
                "fromEvent": 0,
            }),
            json!({
                "id": "m1",
                "role": "assistant",
                "parts": thoughts.clone(),
                "fold": {
                    "id": "m1",
                    "last": "m1",
                    "from": 25,
                    "shown": [],
                    "calls": 0,
                    "took": 14988,
                    "thought": true,
                },
                "fromEvent": 1,
            }),
            json!({
                "id": "m2",
                "role": "user",
                "parts": [{ "kind": "text", "id": "u2", "text": "see bruv." }],
                "fromEvent": 2,
            }),
        ];
        attach(&updates, None, cut_rows, None, window);
        assert!(
            has_toggle(window, "work:m1"),
            "cut-off thinking fold must render a chevron toggle"
        );
        assert_eq!(
            scroll_max(&bench, window),
            px(0.),
            "cut-off thinking fold must keep its thinking trace shut"
        );

        let reader = window.update(|_, cx| {
            let chat = bench.read(cx).chats.open.get("worker-1").expect("chat");
            chat.reader.clone()
        });
        reader.update(window, |reading, cx| {
            reading.opened.insert("m1".into());
            cx.notify();
        });
        assert!(
            scroll_max(&bench, window) > px(100.),
            "opening the chevron toggle reveals the full folded thinking trace"
        );
        assert!(
            !has_more_clamp(window),
            "expanded thinking trace must render unclipped without more/less clamps"
        );

        // 2. Completed 0-tool-call thinking + reply turn (reproduces Task #4527 / 17:10 IST):
        // must start folded shut with a chevron toggle (`work:m11`), hide all thinking rows while
        // shut (even if legacy wire JSON includes `staysOpen: true`), and expand to full unclipped
        // thinking tokens when clicked.
        let mut pure_parts = thoughts.clone();
        pure_parts.push(json!({
            "kind": "text",
            "id": "reply-1",
            "text": "Holding for Rundeck #10084 (marketingiq-worker DEV deploy check at 17:11 IST) before waking @Shigeru.",
        }));
        let pure_rows = vec![
            json!({
                "id": "m10",
                "role": "assistant",
                "parts": [{
                    "kind": "text",
                    "id": "prev-1",
                    "text": "Compacted. Waiting on Trigger 12317.",
                }],
                "fromEvent": 10,
            }),
            json!({
                "id": "m11",
                "role": "assistant",
                "parts": pure_parts,
                "fold": {
                    "id": "m11",
                    "last": "m11",
                    "from": 25,
                    "shown": [25],
                    "calls": 0,
                    "took": 14375,
                    "thought": true,
                    "staysOpen": true,
                },
                "fromEvent": 11,
            }),
        ];
        attach(&updates, None, pure_rows, None, window);
        assert!(
            has_toggle(window, "work:m11"),
            "completed 0-tool-call thinking turn must render a chevron toggle"
        );
        assert_eq!(
            scroll_max(&bench, window),
            px(0.),
            "completed 0-tool-call thinking turn must hide its thinking rows while shut"
        );
        reader.update(window, |reading, cx| {
            reading.opened.insert("m11".into());
            cx.notify();
        });
        assert!(
            scroll_max(&bench, window) > px(100.),
            "clicking the chevron expands full thinking rows on a 0-tool-call turn"
        );
        assert!(
            !has_more_clamp(window),
            "expanded 0-tool-call thinking trace must render unclipped without more/less clamps"
        );

        // 3. Mid-turn trigger cut-off thinking run folds shut with a chevron and opens cleanly.
        let trigger_rows = vec![
            json!({
                "id": "m20",
                "role": "user",
                "parts": [{ "kind": "text", "id": "u20", "text": "Watch deploy" }],
                "fromEvent": 20,
            }),
            json!({
                "id": "m21",
                "role": "assistant",
                "parts": thoughts,
                "fold": {
                    "id": "m21",
                    "last": "m21",
                    "from": 25,
                    "shown": [],
                    "calls": 0,
                    "took": 9000,
                    "thought": true,
                },
                "fromEvent": 21,
            }),
            json!({
                "id": "m22",
                "role": "user",
                "parts": [{ "kind": "text", "id": "u22", "text": "Rundeck #10084 finished" }],
                "letters": [{
                    "agentId": "sikemux",
                    "name": "Sikemux",
                    "cli": "sikemux",
                    "text": "Rundeck #10084 finished",
                    "kind": "trigger",
                    "trigger": { "title": "Rundeck #10084", "prompt": "Check deploy" },
                }],
                "fromEvent": 22,
            }),
        ];
        attach(&updates, None, trigger_rows, None, window);
        assert!(
            has_toggle(window, "work:m21"),
            "trigger-cut thinking fold must render a chevron toggle"
        );
        assert_eq!(
            scroll_max(&bench, window),
            px(0.),
            "trigger-cut thinking fold must hide its thinking rows while shut"
        );
        reader.update(window, |reading, cx| {
            reading.opened.insert("m21".into());
            cx.notify();
        });
        assert!(
            scroll_max(&bench, window) > px(100.),
            "clicking the chevron expands trigger-cut thinking rows"
        );
    }

    #[gpui::test]
    fn optimistic_permission_mode_flips_immediately_coalesces_and_reconciles(
        cx: &mut gpui::TestAppContext,
    ) {
        use sikemux_wire::protocol::PermissionMode;

        let (bench, updates, mut asked, window) = chatting(cx);
        updates
            .send(Update::Connected("test".into()))
            .expect("connected");
        let head = ChatHead {
            connection: ChatConnection::Ready,
            permission_mode: PermissionMode::WorkspaceWrite,
            ..ChatHead::default()
        };
        updates
            .send(Update::Chat(
                "worker-1".into(),
                ChatNews::Attached(ChatAttached::from_wire(ChatAttachment::Live {
                    view: json!({
                        "head": head,
                        "rows": [],
                        "subagents": {},
                        "olderBefore": null,
                    }),
                    mark: ChatMark {
                        feed: "f1".into(),
                        seq: 1,
                    },
                })),
            ))
            .expect("attached");
        settle(window);
        while asked.try_recv().is_ok() {}

        // 1. Clicking Safe -> YOLO updates effective_permission_mode synchronously before any core reply.
        window.update(|_, cx| {
            bench.update(cx, |bench, cx| {
                assert_eq!(
                    bench.effective_permission_mode("worker-1"),
                    Some(PermissionMode::WorkspaceWrite)
                );
                bench.switch_mode("worker-1", PermissionMode::Bypass, cx);
                assert_eq!(
                    bench.effective_permission_mode("worker-1"),
                    Some(PermissionMode::Bypass)
                );
            });
        });

        let gen1 = match asked.try_recv().expect("ask 1") {
            Ask::Chat(ChatAsk::Mode {
                agent,
                mode,
                generation,
            }) => {
                assert_eq!(agent, "worker-1");
                assert_eq!(mode, PermissionMode::Bypass);
                generation
            }
            _ => panic!("expected ChatAsk::Mode"),
        };

        // 2. Rapid second toggle flips back to WorkspaceWrite using optimistic state, not stale view.
        window.update(|_, cx| {
            bench.update(cx, |bench, cx| {
                bench.switch_mode("worker-1", PermissionMode::WorkspaceWrite, cx);
                assert_eq!(
                    bench.effective_permission_mode("worker-1"),
                    Some(PermissionMode::WorkspaceWrite)
                );
            });
        });
        let gen2 = match asked.try_recv().expect("ask 2") {
            Ask::Chat(ChatAsk::Mode {
                mode, generation, ..
            }) => {
                assert_eq!(mode, PermissionMode::WorkspaceWrite);
                assert!(generation > gen1);
                generation
            }
            _ => panic!("expected second ChatAsk::Mode"),
        };

        // 3. Stale gen1 settle + stale ChatHead(Bypass) must NOT flicker back to Bypass.
        updates
            .send(Update::Chat(
                "worker-1".into(),
                ChatNews::ModeSettled {
                    generation: gen1,
                    mode: PermissionMode::Bypass,
                    error: None,
                },
            ))
            .expect("stale settle");
        updates
            .send(Update::Chat(
                "worker-1".into(),
                ChatNews::Changes {
                    seq: 2,
                    changes: crate::chat::changes::read(json!([
                        { "op": "head", "set": { "permissionMode": "bypass" } }
                    ])),
                },
            ))
            .expect("stale head");
        settle(window);
        window.update(|_, cx| {
            assert_eq!(
                bench.read(cx).effective_permission_mode("worker-1"),
                Some(PermissionMode::WorkspaceWrite),
                "stale gen1 reply/head must never overwrite newer gen2 optimistic selection"
            );
        });

        // 4. Error on latest generation (e.g. org policy denial) rolls back cleanly to authoritative head.
        updates
            .send(Update::Chat(
                "worker-1".into(),
                ChatNews::ModeSettled {
                    generation: gen2,
                    mode: PermissionMode::WorkspaceWrite,
                    error: Some("Blocked by org policy".into()),
                },
            ))
            .expect("gen2 error");
        settle(window);
        window.update(|_, cx| {
            assert_eq!(
                bench.read(cx).effective_permission_mode("worker-1"),
                Some(PermissionMode::Bypass),
                "error on current generation must revert optimistic override to authoritative head"
            );
            assert!(
                !bench
                    .read(cx)
                    .chats
                    .optimistic_modes
                    .contains_key("worker-1"),
                "optimistic entry must be cleared on rollback"
            );
        });

        // 5. Multi-window coalescing: if another window supersedes our in-flight generation and
        // settles with generation > opt_gen, clear our stale in-flight override instead of wedging.
        window.update(|_, cx| {
            bench.update(cx, |bench, cx| {
                bench.switch_mode("worker-1", PermissionMode::WorkspaceWrite, cx);
                assert!(bench.chats.optimistic_modes.contains_key("worker-1"));
            });
        });
        let gen_window_a = match asked.try_recv().expect("ask window a") {
            Ask::Chat(ChatAsk::Mode { generation, .. }) => generation,
            _ => panic!("expected ChatAsk::Mode"),
        };
        let gen_window_b = crate::chat::next_mode_generation();
        assert!(gen_window_b > gen_window_a);
        updates
            .send(Update::Chat(
                "worker-1".into(),
                ChatNews::ModeSettled {
                    generation: gen_window_b,
                    mode: PermissionMode::Bypass,
                    error: None,
                },
            ))
            .expect("window b settled");
        settle(window);
        window.update(|_, cx| {
            assert!(
                !bench
                    .read(cx)
                    .chats
                    .optimistic_modes
                    .contains_key("worker-1"),
                "newer generation settled from another window must clear superseded in-flight override"
            );
            assert_eq!(
                bench.read(cx).effective_permission_mode("worker-1"),
                Some(PermissionMode::Bypass)
            );
        });

        // 5b. Same when Window A already settled (in_flight: false, <2s grace) and Window B settles newer gen.
        window.update(|_, cx| {
            bench.update(cx, |bench, cx| {
                bench.switch_mode("worker-1", PermissionMode::WorkspaceWrite, cx);
            });
        });
        let gen_settled_a = match asked.try_recv().expect("ask settled a") {
            Ask::Chat(ChatAsk::Mode { generation, .. }) => generation,
            _ => panic!("expected ChatAsk::Mode"),
        };
        updates
            .send(Update::Chat(
                "worker-1".into(),
                ChatNews::ModeSettled {
                    generation: gen_settled_a,
                    mode: PermissionMode::WorkspaceWrite,
                    error: None,
                },
            ))
            .expect("settled a");
        settle(window);
        window.update(|_, cx| {
            let opt = bench
                .read(cx)
                .chats
                .optimistic_modes
                .get("worker-1")
                .expect("still in <2s settled grace window while head is Bypass");
            assert!(!opt.in_flight);
        });
        let gen_later_b = crate::chat::next_mode_generation();
        updates
            .send(Update::Chat(
                "worker-1".into(),
                ChatNews::ModeSettled {
                    generation: gen_later_b,
                    mode: PermissionMode::Bypass,
                    error: Some("other window error".into()),
                },
            ))
            .expect("later b");
        settle(window);
        window.update(|_, cx| {
            assert!(
                !bench
                    .read(cx)
                    .chats
                    .optimistic_modes
                    .contains_key("worker-1"),
                "newer generation from another window must also clear settled <2s override"
            );
        });

        // 6. Disconnect (Update::Lost) clears any stuck in-flight optimistic override.
        window.update(|_, cx| {
            bench.update(cx, |bench, cx| {
                bench.switch_mode("worker-1", PermissionMode::WorkspaceWrite, cx);
                assert!(bench.chats.optimistic_modes.contains_key("worker-1"));
            });
        });
        updates
            .send(Update::Lost("connection dropped".into()))
            .expect("lost");
        settle(window);
        window.update(|_, cx| {
            assert!(
                !bench
                    .read(cx)
                    .chats
                    .optimistic_modes
                    .contains_key("worker-1"),
                "disconnect must clear in-flight optimistic overrides"
            );
        });

        // 7. Stopped-but-open chat (mark == None with frozen head=Bypass) prefers saved DeviceView mode (Auto).
        window.update(|_, cx| {
            assert_eq!(
                bench.read(cx).authoritative_permission_mode("worker-1"),
                Some(PermissionMode::Bypass),
                "live attached chat uses live ChatHead mode"
            );
        });
        updates
            .send(Update::Chat(
                "worker-1".into(),
                ChatNews::Attached(ChatAttached::Missing),
            ))
            .expect("stopped");
        settle(window);
        window.update(|_, cx| {
            assert_eq!(
                bench.read(cx).authoritative_permission_mode("worker-1"),
                Some(PermissionMode::Auto),
                "stopped open chat must prefer saved workspace mode over frozen ChatHead"
            );
        });
    }
}
