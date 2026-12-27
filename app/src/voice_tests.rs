use super::*;
use gpui::{AppContext, TestAppContext};

const ARTIFACT: &str = "page:launch:agent-wren";
const ASK: &str = "call:ship-it";

/// The voice helper's part of a dictation into `owner`: it is listening.
fn speak(voice: &mut Dictation, owner: &str) {
    voice.phase = Phase::Listening;
    voice.take += 1;
    voice.recording = true;
    voice.target = Some(Target::Chat(owner.to_owned()));
}

fn hear(voice: &mut Dictation, text: &str, cx: &mut Context<Dictation>) {
    let text = text.to_owned();
    voice.heard(&VoiceEvent::Transcript { text }, cx);
}

#[gpui::test]
fn a_second_dictation_leaves_the_first_ones_words_on_their_way(cx: &mut TestAppContext) {
    let voice = cx.new(|_| Dictation::default());
    voice.update(cx, |voice, cx| {
        speak(voice, ARTIFACT);
        assert!(voice.send_after_words(ARTIFACT, true, cx));
        hear(voice, "round the totals", cx);
        speak(voice, ASK);
        voice.keep_in_draft(ASK, cx);
        hear(voice, "ship it", cx);

        assert_eq!(voice.cleaned(1), Some(Some(true)), "the first still sends");
        assert_eq!(voice.cleaned(2), Some(None), "the second stays a draft");
    });
}

#[gpui::test]
fn silence_sends_nothing_then_or_later(cx: &mut TestAppContext) {
    let voice = cx.new(|_| Dictation::default());
    voice.update(cx, |voice, cx| {
        speak(voice, ASK);
        voice.send_after_words(ASK, false, cx);
        hear(voice, "", cx);
        assert_eq!(voice.cleaned(1), None);
        assert!(
            voice.affected().any(|owner| owner == ASK),
            "its composer redraws without the strip"
        );

        speak(voice, ASK);
        voice.finish(cx);
        hear(voice, "ship it", cx);
        assert_eq!(voice.cleaned(2), Some(None));
    });
}

#[gpui::test]
fn discard_drops_only_its_own_composers_words(cx: &mut TestAppContext) {
    let voice = cx.new(|_| Dictation::default());
    voice.update(cx, |voice, cx| {
        speak(voice, ARTIFACT);
        voice.keep_in_draft(ARTIFACT, cx);
        hear(voice, "round the totals", cx);
        speak(voice, ASK);
        voice.discard(ARTIFACT, cx);

        assert_eq!(voice.cleaned(1), None, "discarded words never arrive");
        assert!(voice.writes_into(ASK), "the other dictation goes on");
    });
}

#[gpui::test]
fn live_call_streams_partials_endpoints_after_silence_and_emits_turn(cx: &mut TestAppContext) {
    use std::cell::RefCell;

    let events: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let captured = Rc::clone(&events);
    let dictation = cx.new(|_| Dictation {
        phase: Phase::Ready,
        target: Some(Target::LiveCall(Some("chief-1".into()))),
        recording: true,
        ..Dictation::default()
    });
    let _sub = cx.update(|cx| {
        cx.subscribe(&dictation, move |_, event, _| match event {
            Heard::LivePartial(text) => captured.borrow_mut().push(format!("partial:{text}")),
            Heard::LiveTurn {
                agent_id, raw_text, ..
            } => captured.borrow_mut().push(format!(
                "turn:{}:{raw_text}",
                agent_id.as_deref().unwrap_or("")
            )),
            Heard::LiveFailed { fatal, message } => captured
                .borrow_mut()
                .push(format!("failed:{fatal}:{message}")),
            Heard::LiveReady => captured.borrow_mut().push("ready".into()),
            Heard::Words { raw_text, .. } => {
                captured.borrow_mut().push(format!("words:{raw_text}"))
            }
            Heard::Say(msg) => captured.borrow_mut().push(format!("say:{msg}")),
            Heard::Started { .. } | Heard::Unused(_) => {}
        })
    });

    dictation.update(cx, |d, cx| {
        d.heard(&VoiceEvent::Listening, cx);
        d.heard(
            &VoiceEvent::Partial {
                text: "check".into(),
            },
            cx,
        );
        assert!(
            d.live_call_speech().is_some(),
            "orb speech signal must be active while capturing live call"
        );
        d.heard(
            &VoiceEvent::Partial {
                text: "check status".into(),
            },
            cx,
        );
    });

    cx.executor()
        .advance_clock(LIVE_TURN_SILENCE + Duration::from_millis(50));
    cx.run_until_parked();

    dictation.update(cx, |d, cx| {
        assert_eq!(d.phase(), Phase::Transcribing);
        d.heard(
            &VoiceEvent::Transcript {
                text: "check status".into(),
            },
            cx,
        );
        assert_eq!(d.phase(), Phase::Ready);
    });

    assert_eq!(
        *events.borrow(),
        vec![
            "partial:check",
            "partial:check status",
            "turn:chief-1:check status",
        ]
    );
}

#[gpui::test]
fn live_call_drops_stale_transcript_after_stop_and_surfaces_fatal_errors(cx: &mut TestAppContext) {
    use std::cell::RefCell;

    let events: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let captured = Rc::clone(&events);
    let dictation = cx.new(|_| Dictation {
        phase: Phase::Transcribing,
        target: Some(Target::LiveCall(Some("chief-1".into()))),
        recording: false,
        ..Dictation::default()
    });
    let _sub = cx.update(|cx| {
        cx.subscribe(&dictation, move |_, event, _| match event {
            Heard::LiveFailed { fatal, message } => captured
                .borrow_mut()
                .push(format!("failed:{fatal}:{message}")),
            Heard::Words { raw_text, .. } => {
                captured.borrow_mut().push(format!("words:{raw_text}"))
            }
            Heard::LiveTurn { raw_text, .. } => {
                captured.borrow_mut().push(format!("turn:{raw_text}"))
            }
            _ => {}
        })
    });

    dictation.update(cx, |d, cx| {
        d.stop_live_call(cx);
        d.heard(
            &VoiceEvent::Transcript {
                text: "stale words".into(),
            },
            cx,
        );
    });
    assert!(events.borrow().is_empty());

    dictation.update(cx, |d, cx| {
        d.target = Some(Target::LiveCall(Some("chief-1".into())));
        d.recording = true;
        d.phase = Phase::Listening;
        d.heard(
            &VoiceEvent::Error {
                reason: Reason::Microphone,
                message: "Microphone access denied.".into(),
            },
            cx,
        );
    });
    assert_eq!(
        *events.borrow(),
        vec!["failed:true:Microphone access denied."]
    );
}
