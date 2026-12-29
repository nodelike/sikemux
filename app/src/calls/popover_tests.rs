use gpui_kit::{Focusable, VisualTestContext};
use serde_json::json;
use sikemux_view::chat::{ChatConnection, ChatHead};
use sikemux_wire::protocol::{ChatAttachment, ChatMark};

use crate::chat::sync::tests::{chatting, settle};
use crate::core::{Ask, ChatAsk, ChatAttached, ChatNews, Update};
use crate::hosts::Place;

/// Where the element whose id is `id` is drawn.
fn bounds_of(id: &str, window: &mut VisualTestContext) -> Option<gpui::Bounds<gpui::Pixels>> {
    window.update(|window, _| {
        (gpui_base::test_support::snapshots(window).iter())
            .find(|element| {
                element.visible()
                    && (element.path().last()).is_some_and(|last| last.to_string() == id)
            })
            .map(|element| element.bounds())
    })
}

#[gpui::test]
fn escape_over_the_asks_popover_never_stops_the_turn_under_it(cx: &mut gpui::TestAppContext) {
    let (bench, updates, mut asked, window) = chatting(cx);
    let running = json!({
        "head": ChatHead {
            connection: ChatConnection::Ready,
            running: true,
            ..ChatHead::default()
        },
        "rows": [],
        "subagents": {},
        "olderBefore": null,
    });
    let attached = ChatAttached::from_wire(ChatAttachment::Live {
        view: running,
        mark: ChatMark {
            feed: "f1".into(),
            seq: 1,
        },
    });
    for update in [
        Update::Connected("test".into()),
        Update::Chat("worker-1".into(), ChatNews::Attached(attached)),
    ] {
        updates.send(update).expect("window listens");
    }
    let asker = json!({ "agentId": "chief", "name": "chief", "cli": "claude" });
    let calls = ["one", "two"].map(|id| {
        serde_json::from_value::<sikemux_view::calls::PersonCall>(json!({
            "id": id, "project": "/tmp/sikemux", "kind": "taste", "asker": asker,
            "about": asker, "question": "Which one?", "canHandBack": false, "state": "open",
            "options": [{ "id": "a", "label": "A" }, { "id": "b", "label": "B" }],
            "raisedAt": 1, "shownIn": [],
        }))
        .expect("call")
    });
    let show = |open: &[sikemux_view::calls::PersonCall], window: &mut VisualTestContext| {
        let mut view = window.update(|_, cx| bench.read(cx).this_view().expect("view").clone());
        view.calls = open.to_vec();
        (updates.send(Update::View(Place::This, Box::new(view)))).expect("window listens");
        settle(window);
    };
    show(&calls, window);
    let draft = window.update(|window, cx| {
        let draft = bench
            .read(cx)
            .composing("worker-1")
            .expect("composer")
            .draft
            .clone();
        draft.update(cx, |draft, cx| draft.focus(window, cx));
        draft
    });
    settle(window);
    while asked.try_recv().is_ok() {}

    let click = |id: &str, window: &mut VisualTestContext| {
        let at = bounds_of(id, window).unwrap_or_else(|| panic!("{id} drawn"));
        window.simulate_click(at.center(), Default::default());
        settle(window);
    };
    let typing = |window: &mut VisualTestContext| {
        window.update(|window, cx| draft.read(cx).focus_handle(cx).is_focused(window))
    };
    let popover_shown = |window: &mut VisualTestContext| {
        window.update(|window, _| {
            gpui_base::test_support::snapshots(window)
                .iter()
                .any(|element| {
                    (element.path().iter()).any(|part| part.to_string() == "calls-popover")
                })
        })
    };
    let mut escapes = |after: &str, window: &mut VisualTestContext| {
        assert!(popover_shown(window), "open {after}");
        window.simulate_keystrokes("escape");
        settle(window);
        assert!(!popover_shown(window), "Escape closes it {after}");
        while let Ok(ask) = asked.try_recv() {
            let stops = matches!(ask, Ask::Chat(ChatAsk::Cancel { .. }));
            assert!(!stops, "Escape stopped the turn {after}");
        }
        assert!(typing(window), "the draft has the keys back {after}");
    };

    click("calls-chip-button", window);
    escapes("just opened", window);

    click("calls-chip-button", window);
    click("call-row-two", window);
    escapes("on turning to another ask", window);

    click("calls-chip-button", window);
    window.update(|window, cx| {
        let cards = bench.read(cx).calls.clone();
        let field = (cards.read(cx).held_field("two")).expect("the open ask's field");
        field.update(cx, |field, cx| field.focus(window, cx));
    });
    settle(window);
    show(&calls[..1], window);
    escapes("once the ask being answered is gone", window);

    click("calls-chip-button", window);
    show(&[], window);
    assert!(!popover_shown(window), "nothing left to ask");
    assert!(
        typing(window),
        "the draft has the keys back with the bell gone"
    );
}
