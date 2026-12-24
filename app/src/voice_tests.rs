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
