//! Regression tests for Transcript find: landing on the newest match (N/N),
//! stepping Up/Down cleanly, and keeping the active match pinned when older
//! rows are prepended or new streaming rows arrive at the bottom.

use std::rc::Rc;

use gpui::{
    div, px, size, AnyElement, App, AppContext, Context, Entity, IntoElement, ParentElement,
    Render, Styled, TestAppContext, VisualTestContext, Window,
};
use gpui_transcript::{Change, Markdown, Pen, Query, Row, Style, Transcript};
use serde_json::json;

struct Message {
    id: String,
    part: String,
    doc: Markdown,
}

impl Message {
    fn new(id: &str, text: &str) -> Self {
        Self {
            id: id.to_owned(),
            part: "p0".to_owned(),
            doc: Markdown::new(&json!([{ "t": "p", "c": [text] }]), 0),
        }
    }
}

impl Row for Message {
    fn id(&self) -> &str {
        &self.id
    }

    fn docs(&self) -> Vec<&Markdown> {
        vec![&self.doc]
    }

    fn doc_name(&self, doc: usize) -> Option<&str> {
        (doc == 0).then_some(self.part.as_str())
    }

    fn doc_named(&self, name: &str) -> Option<usize> {
        (name == self.part).then_some(0)
    }
}

struct Shell(Entity<Transcript<Message>>);

impl Render for Shell {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

fn draw_row(
    rows: &[Message],
    ix: usize,
    pen: &Pen,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    match rows.get(ix) {
        Some(row) => div()
            .w_full()
            .child(pen.markdown(row.id.clone(), &row.doc, window, cx))
            .into_any_element(),
        None => div().into_any_element(),
    }
}

fn setup(
    rows: Vec<Message>,
    cx: &mut TestAppContext,
) -> (Entity<Transcript<Message>>, &mut VisualTestContext) {
    let transcript = cx.new(|cx| Transcript::new(rows, Rc::new(Style::default()), draw_row, cx));
    let (_, cx) = cx.add_window_view({
        let transcript = transcript.clone();
        |_, _| Shell(transcript)
    });
    cx.simulate_resize(size(px(600.), px(400.)));
    cx.run_until_parked();
    (transcript, cx)
}

#[gpui::test]
fn find_lands_on_last_match_and_steps_up_and_down_cleanly(cx: &mut TestAppContext) {
    let rows = vec![
        Message::new("r1", "first tasks item"),
        Message::new("r2", "no match here"),
        Message::new("r3", "second tasks and third tasks"),
        Message::new("r4", "latest tasks entry"),
    ];
    let (transcript, cx) = setup(rows, cx);

    transcript.update(cx, |t, cx| {
        t.find(
            Some(Query {
                text: "tasks".into(),
                match_case: false,
                whole_word: true,
            }),
            cx,
        );
    });
    cx.run_until_parked();

    // Fresh search lands on the last (most recent) match: 4/4 (0-indexed: 3 of 4).
    transcript.read_with(cx, |t, _| {
        assert_eq!(t.found(), (3, 4));
        assert_eq!(t.found_at(), Some(("r4", "p0", 0)));
    });

    // Up (forward = false) moves cleanly to 3/4 -> 2/4 -> 1/4 -> wraps to 4/4.
    transcript.update(cx, |t, cx| t.step(false, cx));
    transcript.read_with(cx, |t, _| {
        assert_eq!(t.found(), (2, 4));
        assert_eq!(t.found_at(), Some(("r3", "p0", 1)));
    });

    transcript.update(cx, |t, cx| t.step(false, cx));
    transcript.read_with(cx, |t, _| {
        assert_eq!(t.found(), (1, 4));
        assert_eq!(t.found_at(), Some(("r3", "p0", 0)));
    });

    transcript.update(cx, |t, cx| t.step(false, cx));
    transcript.read_with(cx, |t, _| {
        assert_eq!(t.found(), (0, 4));
        assert_eq!(t.found_at(), Some(("r1", "p0", 0)));
    });

    // Down (forward = true) moves forward 1/4 -> 2/4, and from 4/4 wraps to 1/4.
    transcript.update(cx, |t, cx| t.step(true, cx));
    transcript.read_with(cx, |t, _| {
        assert_eq!(t.found(), (1, 4));
        assert_eq!(t.found_at(), Some(("r3", "p0", 0)));
    });

    transcript.update(cx, |t, cx| {
        t.step(true, cx);
        t.step(true, cx);
    });
    transcript.read_with(cx, |t, _| {
        assert_eq!(t.found(), (3, 4));
        assert_eq!(t.found_at(), Some(("r4", "p0", 0)));
    });

    transcript.update(cx, |t, cx| t.step(true, cx));
    transcript.read_with(cx, |t, _| {
        assert_eq!(t.found(), (0, 4));
        assert_eq!(t.found_at(), Some(("r1", "p0", 0)));
    });
}

#[gpui::test]
fn prepending_older_rows_and_streaming_new_rows_keep_active_match_pinned(cx: &mut TestAppContext) {
    let rows = vec![
        Message::new("r10", "recent tasks A"),
        Message::new("r11", "recent tasks B"),
    ];
    let (transcript, cx) = setup(rows, cx);

    transcript.update(cx, |t, cx| {
        t.find(
            Some(Query {
                text: "tasks".into(),
                match_case: false,
                whole_word: true,
            }),
            cx,
        );
    });
    cx.run_until_parked();

    // Landed on r11 (2/2). Step Up once to r10 (1/2).
    transcript.read_with(cx, |t, _| {
        assert_eq!(t.found(), (1, 2));
        assert_eq!(t.found_at(), Some(("r11", "p0", 0)));
    });
    transcript.update(cx, |t, cx| t.step(false, cx));
    transcript.read_with(cx, |t, _| {
        assert_eq!(t.found(), (0, 2));
        assert_eq!(t.found_at(), Some(("r10", "p0", 0)));
    });

    // Prepend 3 older rows with 4 older matches.
    let older = vec![
        Message::new("r1", "old tasks one"),
        Message::new("r2", "old tasks two and tasks three"),
        Message::new("r3", "old tasks four"),
    ];
    transcript.update(cx, |t, cx| t.push(Change::Prepend(older), cx));
    cx.run_until_parked();

    // Active match stays pinned on r10, shifting cleanly from 1/2 -> 5/6 (index 4 of 6).
    transcript.read_with(cx, |t, _| {
        assert_eq!(t.found(), (4, 6));
        assert_eq!(t.found_at(), Some(("r10", "p0", 0)));
    });

    // A new streaming message arrives at the bottom with another match.
    transcript.update(cx, |t, cx| {
        t.push(Change::Put(Message::new("r12", "streamed tasks C")), cx);
    });
    cx.run_until_parked();

    // Selection must NOT be ripped away to r12; stays pinned on r10 (5/7, index 4 of 7).
    transcript.read_with(cx, |t, _| {
        assert_eq!(t.found(), (4, 7));
        assert_eq!(t.found_at(), Some(("r10", "p0", 0)));
    });
}
