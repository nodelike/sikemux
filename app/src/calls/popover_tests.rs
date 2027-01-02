use gpui_kit::{
    point, px, AppContext, Focusable, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels,
    Point, VisualTestContext,
};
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

#[gpui::test]
fn answering_the_last_ask_returns_typing_to_the_chat_composer(cx: &mut gpui::TestAppContext) {
    let (bench, updates, _asked, window) = chatting(cx);
    let ready = json!({
        "head": ChatHead {
            connection: ChatConnection::Ready,
            running: false,
            ..ChatHead::default()
        },
        "rows": [],
        "subagents": {},
        "olderBefore": null,
    });
    let attached = ChatAttached::from_wire(ChatAttachment::Live {
        view: ready,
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
    let call = serde_json::from_value::<sikemux_view::calls::PersonCall>(json!({
        "id": "ask-1", "project": "/tmp/sikemux", "kind": "taste", "asker": asker,
        "about": asker, "question": "Proceed?", "canHandBack": false, "state": "open",
        "options": [{ "id": "yes", "label": "Yes" }],
        "raisedAt": 1, "shownIn": [],
    }))
    .expect("call");

    let show = |open: &[sikemux_view::calls::PersonCall], window: &mut VisualTestContext| {
        let mut view = window.update(|_, cx| bench.read(cx).this_view().expect("view").clone());
        view.calls = open.to_vec();
        updates
            .send(Update::View(Place::This, Box::new(view)))
            .expect("window listens");
        settle(window);
    };
    show(&[call], window);

    let draft = window.update(|_, cx| {
        bench
            .read(cx)
            .composing("worker-1")
            .expect("composer")
            .draft
            .clone()
    });

    // Open the Asks popover, verify a real mounted open popover keeps focus across settle_keys,
    // then focus the ask's reply input and answer/clear the ask.
    let at = bounds_of("calls-chip-button", window).expect("calls-chip-button drawn");
    window.simulate_click(at.center(), Default::default());
    settle(window);
    window.update(|window, cx| {
        let popover = bench
            .read(cx)
            .popover_focus(cx)
            .expect("mounted asks popover registered with keyboard");
        let root_focus = bench.read(cx).keys.focus.clone();
        assert!(
            root_focus.contains(&popover, window),
            "mounted open popover must sit under workbench keys.focus"
        );
        root_focus.focus(window, cx);
        bench.update(cx, |bench, cx| bench.settle_keys(window, cx));
        assert!(
            popover.contains_focused(window, cx),
            "mounted open popover must keep focus when settle_keys runs"
        );
    });
    settle(window);

    window.update(|window, cx| {
        let cards = bench.read(cx).calls.clone();
        let field = cards.read(cx).held_field("ask-1").expect("ask reply field");
        field.update(cx, |field, cx| field.focus(window, cx));
    });
    settle(window);

    // Clear the ask (simulating answer completion unmounting the card and bell).
    show(&[], window);

    let composer_focused =
        window.update(|window, cx| draft.read(cx).focus_handle(cx).is_focused(window));
    assert!(
        composer_focused,
        "answering the last ask must return focus to the chat composer"
    );

    window.simulate_input("ship it");
    settle(window);
    let typed = window.update(|_, cx| draft.read(cx).value().to_string());
    assert_eq!(
        typed, "ship it",
        "typing after answering an ask must insert text into the chat draft"
    );

    // Stale unmounted PopoverState with is_open() == true must not trap focus in settle_keys,
    // whether focus starts on the unmounted popover, workbench keys.focus, or blurred (None).
    let _stale_popover = window.update(|window, cx| {
        let stale = cx.new(|cx| gpui_kit::component::popover::PopoverState::new(true, cx));
        let bench_weak = bench.downgrade();
        stale.update(cx, |_, cx| {
            crate::keyboard::keep_in_popover(&bench_weak, window, cx);
        });
        let handle = stale.read(cx).focus_handle(cx);
        let root_focus = bench.read(cx).keys.focus.clone();
        assert!(
            !root_focus.contains(&handle, window),
            "unmounted stale popover must not be contained in workbench keys.focus"
        );

        handle.focus(window, cx);
        bench.update(cx, |bench, cx| bench.settle_keys(window, cx));
        assert!(
            draft.read(cx).focus_handle(cx).is_focused(window),
            "stale unmounted popover focused directly must recover to chat draft"
        );

        root_focus.focus(window, cx);
        bench.update(cx, |bench, cx| bench.settle_keys(window, cx));
        assert!(
            draft.read(cx).focus_handle(cx).is_focused(window),
            "stale unmounted popover must not steal focus when keys.focus settles"
        );

        window.blur(cx);
        bench.update(cx, |bench, cx| bench.settle_keys(window, cx));
        assert!(
            draft.read(cx).focus_handle(cx).is_focused(window),
            "stale unmounted popover must not steal focus after window.blur()"
        );
        stale
    });
    settle(window);

    let recovered = window.update(|window, cx| draft.read(cx).focus_handle(cx).is_focused(window));
    assert!(
        recovered,
        "stale unmounted popover must not steal or trap focus from the chat composer"
    );
    window.simulate_input(" now");
    settle(window);
    let typed_after = window.update(|_, cx| draft.read(cx).value().to_string());
    assert_eq!(typed_after, "ship it now");
}

#[gpui::test]
fn one_press_on_an_option_chooses_it_wherever_it_lands(cx: &mut gpui::TestAppContext) {
    let (bench, updates, _asked, window) = chatting(cx);
    let asker = json!({ "agentId": "chief", "name": "chief", "cli": "claude" });
    let call = serde_json::from_value::<sikemux_view::calls::PersonCall>(json!({
        "id": "ask-1", "project": "/tmp/sikemux", "kind": "taste", "asker": asker,
        "about": asker, "question": "Which one?", "canHandBack": false, "state": "open",
        "options": [
            { "id": "a", "label": "Keep the long label", "detail": "Some words that say more" },
            { "id": "b", "label": "Take the other label", "detail": "Other words that say more" },
        ],
        "pick": "a", "against": "It costs more words than the other one",
        "raisedAt": 1, "shownIn": [],
    }))
    .expect("call");
    updates
        .send(Update::Connected("test".into()))
        .expect("window listens");
    settle(window);
    let mut view = window.update(|_, cx| bench.read(cx).this_view().expect("view").clone());
    view.calls = vec![call.clone()];
    updates
        .send(Update::View(Place::This, Box::new(view)))
        .expect("window listens");
    settle(window);
    let bell = bounds_of("calls-chip-button", window).expect("bell drawn");
    window.simulate_click(bell.center(), Modifiers::none());
    settle(window);

    let chosen = |window: &mut VisualTestContext| {
        window.update(|_, cx| bench.read(cx).calls.read(cx).chosen(&call))
    };
    let press = |at: Point<Pixels>, slip: f32, clicks: usize, window: &mut VisualTestContext| {
        let to = at + point(px(slip), px(0.));
        window.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            click_count: clicks,
            ..Default::default()
        });
        window.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        settle(window);
        window.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position: to,
            click_count: clicks,
            ..Default::default()
        });
        settle(window);
    };
    for id in ["a", "b"] {
        let row = bounds_of(&format!("call-ask-1-{id}"), window).expect("row drawn");
        // Every few points down the row covers its padding, label, detail and point against.
        let steps = (f32::from(row.size.height) / 6.) as usize;
        for step in 0..steps {
            for across in [18., 60.] {
                let at = row.origin + point(px(across), px(3. + 6. * step as f32));
                for (slip, clicks) in [(0., 1), (25., 1), (0., 2)] {
                    window.update(|_, cx| {
                        let cards = bench.read(cx).calls.clone();
                        cards.update(cx, |cards, cx| {
                            cards.chosen.clear();
                            cx.notify();
                        });
                    });
                    settle(window);
                    press(at, slip, clicks, window);
                    assert_eq!(chosen(window), [id], "{at:?} slip {slip} clicks {clicks}");
                    let selected = window.update(gpui_base::TextSelection::selected_text);
                    assert_eq!(selected, "", "a press on a row selects no text");
                }
            }
        }
        let middle = bounds_of(&format!("call-ask-1-{id}"), window).expect("row drawn");
        press(middle.center(), 0., 2, window);
        assert_eq!(chosen(window), [id], "a double click keeps the choice");
    }
}
