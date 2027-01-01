//! A subagent's own chat: the rows it wrote, shown over its parent's pane until the reader goes
//! back. The parent's rows show a subagent as one line, and pressing that line opens this.

use std::rc::Rc;

use gpui_kit::{
    div, px, AnyElement, App, AppContext, Context, Entity, InteractiveElement, IntoElement,
    ParentElement, StyleRefinement, Styled,
};
use gpui_transcript::{Change, Transcript};

use super::rows::{card_of, row, Drawn};
use super::{Chat, ChatRow, Looks, Reading};
use crate::agents::rows::AgentRow;
use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_1, SPACE_2, SPACE_3};
use crate::ui::IconButton;
use crate::workbench::Workbench;

/// The subagent whose chat is open, and its rows, which keep arriving while it is.
pub(crate) struct Opened {
    pub(super) session: String,
    transcript: Entity<Transcript<ChatRow>>,
}

impl Opened {
    /// Takes a change to one of the subagent's rows, as the chat's feed sends it.
    pub(super) fn push(&self, change: Change<ChatRow>, cx: &mut App) {
        self.transcript
            .update(cx, |transcript, cx| transcript.push(change, cx));
    }
}

impl Chat {
    /// Opens the chat of the subagent `session` over this chat's pane. Its rows move into the
    /// chat opened, which is where they change from then on.
    pub(crate) fn open_subagent(&mut self, session: &str, cx: &mut App) {
        self.close_subagent(cx);
        let rows = (self.reader)
            .update(cx, |reading, _| reading.subagents.remove(session))
            .unwrap_or_default();
        let parent = self.looks.borrow().clone();
        let reader = cx.new(|_| Reading::default());
        let looks = Rc::new(Looks::new(
            Tokens::get(cx),
            &parent.provider,
            (reader.clone(), Rc::default()),
            (parent.bench.clone(), self.target.asks().clone()),
            parent.agent.clone(),
            parent.files.clone(),
        ));
        let text = looks.rescale(parent.scale.get());
        let transcript = cx.new(|cx| {
            cx.observe(&reader, |_, _, cx| cx.notify()).detach();
            Transcript::new(
                rows,
                text,
                move |rows, ix, pen, window, cx| {
                    looks.reader.clone().update(cx, |reading, cx| {
                        reading.row_index.sync(rows);
                        let looks = Drawn {
                            looks: &looks,
                            reading,
                            window: None,
                        };
                        row(rows, ix, pen, &looks, window, cx)
                    })
                },
                cx,
            )
            .from_top(cx)
        });
        self.subagent = Some(Opened {
            session: session.to_owned(),
            transcript,
        });
    }

    /// Goes back to this chat's own rows, which take the subagent's back as they stand.
    pub(crate) fn close_subagent(&mut self, cx: &mut App) {
        let Some(opened) = self.subagent.take() else {
            return;
        };
        let rows: Vec<ChatRow> = (opened.transcript.read(cx).rows().iter())
            .map(|row| ChatRow::new(row.message.clone()))
            .collect();
        self.reader.update(cx, |reading, _| {
            reading.subagents.insert(opened.session, rows);
        });
    }

    /// The subagent chat open over this one, when the rows of `session` are its to take.
    pub(super) fn subagent_open(&self, session: &str) -> Option<&Opened> {
        (self.subagent.as_ref()).filter(|opened| opened.session == session)
    }
}

impl Workbench {
    pub(crate) fn open_subagent(&mut self, agent: &str, session: &str, cx: &mut Context<Self>) {
        if let Some(chat) = self.chats.open.get_mut(agent) {
            chat.open_subagent(session, cx);
            cx.notify();
        }
    }

    fn close_subagent(&mut self, agent: &str, cx: &mut Context<Self>) {
        if let Some(chat) = self.chats.open.get_mut(agent) {
            chat.close_subagent(cx);
            cx.notify();
        }
    }
}

/// The subagent's chat over its parent's pane: a line to go back by, with who the subagent is
/// and how it stands, over its rows.
pub(super) fn pane(
    agent: &AgentRow,
    chat: &Chat,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let opened = chat.subagent.as_ref()?;
    let t = Tokens::get(cx).clone();
    let (transcript, session) = (chat.transcript.clone(), opened.session.clone());
    let card = chat.reader.update(cx, |reading, cx| {
        let rows = transcript.read(cx).rows();
        reading.row_index.sync(rows);
        card_of(rows, &reading.row_index, &session).cloned()
    });
    let back = cx.listener({
        let agent = agent.id.clone();
        move |bench, _, _, cx| bench.close_subagent(&agent, cx)
    });
    let who =
        card.map(|card| super::live::subagent_line(&card, &agent.provider, None, &t, cx).flex_1());
    let head = div()
        .w_full()
        .max_w(super::column::rows(cx))
        .px(SPACE_3)
        .pt(SPACE_2)
        .pb(SPACE_1)
        .flex()
        .items_center()
        .gap(SPACE_1)
        .child(
            IconButton::new("subagent-back", Icon::Chevron, t!("Back to the chat"))
                .glyph(11.)
                .turned(std::f32::consts::PI)
                .on_click(back),
        )
        .children(who);
    Some(
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(theme::page_ground(&t))
            .flex()
            .flex_col()
            .child(div().w_full().flex().justify_center().child(head))
            .child(div().h(px(1.)).bg(t.line))
            .child(
                div().flex_1().min_h_0().child(
                    opened
                        .transcript
                        .clone()
                        .cached(StyleRefinement::default().size_full()),
                ),
            )
            .into_any_element(),
    )
}
