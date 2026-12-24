//! Unified Mac Voice UX: dictation written inline in a chat's composer, global Fn / right ⌥
//! hold-to-talk, the one-tap Live Call card with its orb, and the bar a minimized call leaves.

pub mod call;
pub mod dictation;
pub mod orb;

use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::WindowExt;
use gpui_kit::{
    div, App, Context, Entity, EventEmitter, IntoElement, Render, SharedString, Subscription, Task,
    Window,
};
use sikemux_calls::call as rpc;
use sikemux_calls::voice::{VoiceDictationStartParams, VoiceDictationStopParams};
use sikemux_voice::{Reason, Stage, Voice, VoiceEvent};
use sikemux_wire::protocol::NetworkChange;
use tokio::sync::mpsc;

use crate::core::Target as CoreTarget;
use crate::voice::dictation::InlineDictation;
use crate::voice::orb::Speech;

/// What clicking a chat's mic does.
pub type Act = Rc<dyn Fn(&mut Window, &mut App)>;

/// Right ⌥ or Fn also begins shortcuts, so hold-to-talk waits briefly to see it held alone.
const START_DELAY: Duration = Duration::from_millis(150);

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Off,
    Unsupported,
    Preparing,
    Ready,
    Listening,
    Transcribing,
}

/// Where the words being spoken go.
#[derive(Clone, PartialEq)]
pub enum Target {
    Chat(String),
    Terminal(crate::terminal::TermKey),
}

/// Which modifier key initiated the current hold-to-talk gesture.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HoldKey {
    RightAlt,
    Fn,
}

/// What the window does with what dictation heard or has to say.
pub enum Heard {
    /// Dictation `take` listens, and wants a Core session to clean its words up.
    Started {
        take: u64,
        target: Option<Target>,
    },
    /// Raw words ready for Core contextual cleanup + delivery (chat, terminal, or clipboard).
    Words {
        take: u64,
        target: Option<Target>,
        raw_text: String,
        core_session_id: Option<String>,
    },
    /// A Core session no words will come for.
    Unused(String),
    Say(SharedString),
}

#[derive(Default)]
pub struct Dictation {
    voice: Option<Voice>,
    phase: Phase,
    /// How much of the local Parakeet model is down, while it downloads.
    downloading: Option<f64>,
    /// Why dictation cannot run here, or why it last stopped.
    reason: Option<SharedString>,
    /// Going offline paused the model's download, which starts again once it is back.
    waiting_for_network: bool,
    target: Option<Target>,
    /// The composer dictation last wrote into, which still has to redraw without it.
    last: Option<String>,
    partial: SharedString,
    recording: bool,
    hold_key: Option<HoldKey>,
    starting: Option<Task<()>>,
    /// Counts dictations, so an answer that comes late finds its own.
    take: u64,
    /// Set to send the message once the words being spoken are in; whether it steers.
    send_after: Option<bool>,
    /// The composer whose mic was clicked during another dictation, which listens next.
    next: Option<String>,
    /// Active Core unified dictation session for glossary extraction + contextual polish.
    core_session_id: Option<String>,
    polish_enabled: bool,
    started_at: Option<Instant>,
    /// When words were being heard, for the strip of bars under them.
    speech: Speech,
    /// Words that are in and wait on the Core to clean them up before they reach their drafts.
    cleaning: Vec<Cleaning>,
    _heard: Option<Task<()>>,
}

struct Cleaning {
    take: u64,
    owner: String,
    words: SharedString,
    started_at: Option<Instant>,
    /// As [`Dictation::send_after`], for these words.
    send_after: Option<bool>,
}

impl EventEmitter<Heard> for Dictation {}

impl Dictation {
    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// How much of the speech model is down, while it downloads.
    pub fn downloading(&self) -> Option<f64> {
        self.downloading
    }

    pub fn reason(&self) -> Option<&SharedString> {
        self.reason.as_ref()
    }

    pub fn network_changed(&mut self, change: NetworkChange, cx: &mut Context<Self>) {
        if change == NetworkChange::Offline || !self.waiting_for_network {
            return;
        }
        self.waiting_for_network = false;
        self.prepare(cx);
    }

    /// Turns local Mac Parakeet dictation on or off as the person's preference says.
    pub fn follow(&mut self, on: bool, cx: &mut Context<Self>) {
        match (on, self.voice.is_some()) {
            (true, false) => {
                let Some(dir) = models_dir() else {
                    return;
                };
                let (events, mut heard) = mpsc::unbounded_channel();
                self.voice = Some(Voice::new(dir, events));
                self._heard = Some(cx.spawn(async move |this, cx| {
                    while let Some(event) = heard.recv().await {
                        if this.update(cx, |this, cx| this.heard(&event, cx)).is_err() {
                            break;
                        }
                    }
                }));
                self.prepare(cx);
            }
            (false, true) => {
                if let Some(voice) = self.voice.take() {
                    voice.shutdown();
                }
                self.settle(Phase::Off, cx);
                *self = Dictation {
                    take: self.take,
                    last: self.last.take(),
                    cleaning: std::mem::take(&mut self.cleaning),
                    ..Dictation::default()
                };
                cx.notify();
            }
            _ => {}
        }
    }

    /// Stops the helper and the model's download, as the app quits.
    pub fn shutdown(&mut self) {
        if let Some(voice) = &self.voice {
            voice.shutdown();
        }
    }

    /// The Core opened `session_id` for dictation `take`, which may be over by now.
    pub fn set_core_session(
        &mut self,
        take: u64,
        session_id: String,
        polish_enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if take != self.take || !self.is_going() {
            return cx.emit(Heard::Unused(session_id));
        }
        self.core_session_id = Some(session_id);
        self.polish_enabled = polish_enabled;
        cx.notify();
    }

    fn prepare(&mut self, cx: &mut Context<Self>) {
        let Some(voice) = &self.voice else {
            return;
        };
        let status = voice.status();
        if !status.supported {
            self.phase = Phase::Unsupported;
            self.reason = status.reason.map(SharedString::from);
            return cx.notify();
        }
        (self.phase, self.reason) = (Phase::Preparing, None);
        self.downloading = (!status.installed).then_some(0.);
        if let Err(error) = voice.prepare() {
            (self.phase, self.reason) = (Phase::Off, Some(error.into()));
        }
        cx.notify();
    }

    fn heard(&mut self, event: &VoiceEvent, cx: &mut Context<Self>) {
        match event {
            VoiceEvent::Progress { stage, fraction } => {
                self.phase = Phase::Preparing;
                self.downloading = (*stage == Stage::Download).then_some(*fraction);
            }
            VoiceEvent::Ready => {
                (self.phase, self.downloading, self.reason) = (Phase::Ready, None, None)
            }
            VoiceEvent::Listening if self.recording && self.phase == Phase::Ready => {
                self.phase = Phase::Listening;
                self.partial = SharedString::default();
                self.started_at = Some(Instant::now());
                self.speech = Speech::default();
            }
            VoiceEvent::Partial { text }
                if matches!(self.phase, Phase::Listening | Phase::Transcribing) =>
            {
                self.partial = text.clone().into();
                self.speech.hear();
            }
            VoiceEvent::Transcript { text } if self.phase == Phase::Transcribing => {
                let next = self.next.take();
                self.deliver(text.clone(), cx);
                if let Some(owner) = next {
                    self.listen_to(owner, cx);
                }
            }
            VoiceEvent::Exited => {
                self.settle(Phase::Off, cx);
                self.reason =
                    Some(t!("The voice helper stopped. Hold Fn or right ⌥ to restart it.").into());
            }
            VoiceEvent::Error { reason, message } => {
                let message: SharedString = message.clone().into();
                let lost = reason.stops_dictation();
                self.settle(if lost { Phase::Off } else { Phase::Ready }, cx);
                if lost {
                    (self.downloading, self.reason) = (None, Some(message.clone()));
                }
                if *reason == Reason::Offline {
                    self.waiting_for_network = true;
                }
                cx.emit(Heard::Say(message));
            }
            // Late news of a dictation already discarded.
            VoiceEvent::Listening
            | VoiceEvent::Partial { .. }
            | VoiceEvent::Transcript { .. }
            | VoiceEvent::Cancelled => return,
        }
        cx.notify();
    }

    /// Whether words are being spoken, or written down.
    fn is_going(&self) -> bool {
        self.recording || self.phase == Phase::Transcribing
    }

    /// Back to `phase` with nothing being spoken. Words already being cleaned up still arrive.
    fn settle(&mut self, phase: Phase, cx: &mut Context<Self>) {
        (self.phase, self.recording) = (phase, false);
        self.partial = SharedString::default();
        if let Some(Target::Chat(owner)) = self.target.take() {
            self.last = Some(owner);
        }
        (self.send_after, self.next, self.started_at) = (None, None, None);
        if let Some(session_id) = self.core_session_id.take() {
            cx.emit(Heard::Unused(session_id));
        }
    }

    /// Stops listening and drops what was said.
    fn cancel(&mut self, cx: &mut Context<Self>) {
        self.hold_key = None;
        self.settle(Phase::Ready, cx);
        if let Some(voice) = &self.voice {
            let _ = voice.cancel();
        }
        cx.notify();
    }

    fn deliver(&mut self, raw_text: String, cx: &mut Context<Self>) {
        if !raw_text.is_empty() {
            let target = self.target.clone();
            if let Some(Target::Chat(owner)) = &target {
                self.cleaning.push(Cleaning {
                    take: self.take,
                    owner: owner.clone(),
                    words: raw_text.clone().into(),
                    started_at: self.started_at,
                    send_after: self.send_after,
                });
            }
            cx.emit(Heard::Words {
                take: self.take,
                target,
                raw_text,
                core_session_id: self.core_session_id.take(),
            });
        }
        self.settle(Phase::Ready, cx);
    }

    /// Takes the words of dictation `take`, now cleaned up, off the way to their draft: `None`
    /// once they were discarded, else whether the message goes with them and if it steers.
    fn cleaned(&mut self, take: u64) -> Option<Option<bool>> {
        let at = (self.cleaning.iter()).position(|cleaning| cleaning.take == take)?;
        Some(self.cleaning.remove(at).send_after)
    }

    fn start_when_ready(&mut self, cx: &mut Context<Self>) {
        let Some(voice) = &self.voice else {
            return;
        };
        match self.phase {
            Phase::Ready => {
                self.take += 1;
                self.recording = true;
                self.started_at = Some(Instant::now());
                self.speech = Speech::default();
                self.polish_enabled = true;
                match voice.start() {
                    Ok(()) => cx.emit(Heard::Started {
                        take: self.take,
                        target: self.target.clone(),
                    }),
                    Err(error) => {
                        self.settle(Phase::Ready, cx);
                        cx.emit(Heard::Say(error.into()));
                    }
                }
            }
            Phase::Off => {
                self.target = None;
                cx.emit(Heard::Say(
                    t!("Loading the speech model. Try again in a moment.").into(),
                ));
                self.prepare(cx);
            }
            Phase::Preparing => {
                self.target = None;
                let said = match self.downloading {
                    Some(fraction) => t!(
                        "The speech model is still downloading ({percent}%).",
                        percent = (fraction * 100.).round()
                    ),
                    None => t!("The speech model is still loading.").to_owned(),
                };
                cx.emit(Heard::Say(said.into()));
            }
            _ => self.target = None,
        }
        cx.notify();
    }

    fn listen_to(&mut self, owner: String, cx: &mut Context<Self>) {
        self.target = Some(Target::Chat(owner));
        self.start_when_ready(cx);
    }

    /// The mic in the composer `owner`: the first click listens and the next one finishes and
    /// cleans up. During a dictation into another composer, it finishes that one and then
    /// listens. Returns whether dictation is off, for the click to turn on.
    pub fn toggle(&mut self, owner: &str, cx: &mut Context<Self>) -> bool {
        if self.voice.is_none() {
            return true;
        }
        if self.is_going() {
            self.next = (!self.writes_into(owner)).then(|| owner.to_owned());
            if self.recording {
                self.finish(cx);
            }
        } else if self.starting.is_none() {
            self.listen_to(owner.to_owned(), cx);
        }
        false
    }

    /// Discards what is being spoken into the composer `owner`, else its words still being
    /// cleaned up, without changing its draft.
    pub fn discard(&mut self, owner: &str, cx: &mut Context<Self>) {
        if self.writes_into(owner) {
            return self.cancel(cx);
        }
        self.cleaning.retain(|cleaning| cleaning.owner != owner);
        cx.notify();
    }

    /// Stops recording and inserts cleaned text into the draft (without sending).
    pub fn keep_in_draft(&mut self, owner: &str, cx: &mut Context<Self>) {
        self.after_words(owner, None, cx);
    }

    /// Hold-to-talk (Fn or right ⌥) went down on its own.
    fn begin_hold(&mut self, key: HoldKey, target: Option<Target>, cx: &mut Context<Self>) {
        if self.voice.is_none() || self.starting.is_some() || self.is_going() {
            return;
        }
        (self.hold_key, self.target) = (Some(key), target);
        self.starting = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(START_DELAY).await;
            this.update(cx, |this, cx| {
                this.starting = None;
                this.start_when_ready(cx)
            })
            .ok();
        }));
    }

    pub fn end_hold(&mut self, cx: &mut Context<Self>) {
        if self.hold_key.is_none() {
            return;
        }
        if self.starting.is_some() {
            return self.abandon_hold(cx);
        }
        self.hold_key = None;
        if self.recording {
            self.finish(cx);
        }
    }

    /// Another key went with the hold modifier, so it was a shortcut rather than speech; or the
    /// window lost the keyboard mid-hold. Dictation the mic started goes on.
    pub fn abandon_hold(&mut self, cx: &mut Context<Self>) {
        if self.hold_key.is_none() {
            return;
        }
        self.hold_key = None;
        if self.starting.take().is_some() {
            self.target = None;
        }
        if self.recording {
            self.cancel(cx);
        }
    }

    fn hold_key(&self) -> Option<HoldKey> {
        self.hold_key
    }

    fn finish(&mut self, cx: &mut Context<Self>) {
        self.recording = false;
        self.phase = Phase::Transcribing;
        if let Some(voice) = &self.voice {
            let _ = voice.stop();
        }
        cx.notify();
    }

    /// Stops dictating into the composer `owner` so what was said goes into its draft, and has
    /// its message sent once it has; whether words are on their way.
    pub fn send_after_words(&mut self, owner: &str, steer: bool, cx: &mut Context<Self>) -> bool {
        self.after_words(owner, Some(steer), cx)
    }

    /// Stops listening for the composer `owner` and says whether its message goes once its words
    /// are in; whether any are on their way.
    fn after_words(&mut self, owner: &str, send: Option<bool>, cx: &mut Context<Self>) -> bool {
        if self.writes_into(owner) {
            self.send_after = send;
            if self.recording {
                self.finish(cx);
            }
            return true;
        }
        let cleaning = (self.cleaning.iter_mut()).rfind(|cleaning| cleaning.owner == owner);
        cleaning
            .map(|cleaning| cleaning.send_after = send)
            .is_some()
    }

    fn writes_into(&self, owner: &str) -> bool {
        self.is_going() && matches!(&self.target, Some(Target::Chat(into)) if into == owner)
    }

    /// Whether there is a mic to show: dictation runs on this Mac.
    pub fn has_mic(&self) -> bool {
        self.phase != Phase::Unsupported && cfg!(target_os = "macos")
    }

    /// When words were being heard, while they are spoken into the composer `owner`.
    pub fn speech_into(&self, owner: &str) -> Option<&Speech> {
        (self.recording && self.writes_into(owner)).then_some(&self.speech)
    }

    /// What the composer `owner` shows in place of its draft and its bar while words are spoken
    /// into it, and while they are cleaned up on their way to the draft.
    pub fn inline_for(&self, owner: &str, acts: dictation::Acts) -> Option<InlineDictation> {
        if self.writes_into(owner) {
            return Some(InlineDictation {
                heard: self.partial.clone(),
                cleaning: !self.recording,
                polish: self.polish_enabled,
                started_at: self.started_at,
                speech: self.speech.clone(),
                acts,
            });
        }
        let cleaning = (self.cleaning.iter()).rfind(|cleaning| cleaning.owner == owner)?;
        Some(InlineDictation {
            heard: cleaning.words.clone(),
            cleaning: true,
            polish: self.polish_enabled,
            started_at: cleaning.started_at,
            speech: Speech::default(),
            acts,
        })
    }

    /// The composers that should redraw when dictation changes or settles.
    pub fn affected(&self) -> impl Iterator<Item = &str> {
        let now = match &self.target {
            Some(Target::Chat(owner)) => Some(owner),
            _ => None,
        };
        let cleaning = self.cleaning.iter().map(|cleaning| &cleaning.owner);
        (now.into_iter().chain(&self.last).chain(cleaning)).map(String::as_str)
    }
}

fn models_dir() -> Option<PathBuf> {
    let home = sikemux_process::paths::home()?;
    Some(
        home.join("Library/Application Support")
            .join(crate::core::IDENTIFIER)
            .join("voice"),
    )
}

impl crate::workbench::Workbench {
    /// Reads the shared Core voice config once on connect so dictation polish and live call
    /// defaults stay aligned with mobile and Settings -> Voice.
    pub fn read_voice_config(&self, cx: &mut Context<Self>) {
        let core = CoreTarget::here(&self.asks);
        let this = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let Ok(cfg) = core
                .request_typed::<rpc::VoiceConfigGet>(sikemux_calls::params::NoParams {})
                .await
            else {
                return;
            };
            let _ = this.update(cx, |bench, cx| {
                bench.voice_config = Some(cfg);
                if bench.settings.read(cx).is_open() {
                    bench.parts.redraw_stage(cx);
                }
            });
        })
        .detach();
    }

    /// Opens a Core session for dictation `take`, so glossary extraction and contextual polish
    /// run once speech finishes. It knows the agent the words are for; Thoughts has none.
    fn open_core_dictation_session(
        &self,
        take: u64,
        target: Option<&Target>,
        cx: &mut Context<Self>,
    ) {
        let agent = match target {
            Some(Target::Chat(owner)) => self.agent_by_id(self.written_to(owner)),
            _ => self.agent(),
        };
        let (agent_id, project) = match agent {
            Some(agent) => (Some(agent.id), Some(agent.project)),
            None => (
                None,
                self.project()
                    .map(|project| project.path.to_string_lossy().into_owned()),
            ),
        };
        let polish_enabled = self
            .voice_config
            .as_ref()
            .is_none_or(|cfg| cfg.polish_enabled);
        let req = CoreTarget::here(&self.asks).request_typed::<rpc::VoiceDictationStart>(Some(
            VoiceDictationStartParams {
                project,
                agent_id,
                polish: Some(polish_enabled),
                ..Default::default()
            },
        ));
        let voice = self.voice.clone();
        cx.spawn(async move |_, cx| {
            if let Ok(session) = req.await {
                voice.update(cx, |voice, cx| {
                    voice.set_core_session(take, session.session_id, polish_enabled, cx);
                });
            }
        })
        .detach();
    }

    /// What discard, keep and send in the composer `owner` do to the words spoken into it.
    pub fn dictation_acts(&self, owner: &str, cx: &mut Context<Self>) -> dictation::Acts {
        let act = |run: fn(&mut Dictation, &str, &mut Context<Dictation>)| -> dictation::Act {
            let (this, owner) = (cx.weak_entity(), owner.to_owned());
            Rc::new(move |_: &mut Window, cx: &mut App| {
                this.update(cx, |bench, cx| {
                    bench.voice.update(cx, |voice, cx| run(voice, &owner, cx));
                    bench.redraw_composer(&owner, cx);
                })
                .ok();
            })
        };
        dictation::Acts {
            on_discard: act(Dictation::discard),
            on_keep: act(Dictation::keep_in_draft),
            on_send: act(|voice, owner, cx| {
                voice.send_after_words(owner, false, cx);
            }),
        }
    }

    /// Fn held on its own, or right ⌥ held on its own, starts dictation into what holds the
    /// keyboard; letting go cleans up and types what was said. Any other modifier makes it a
    /// shortcut.
    pub fn voice_keys(
        &mut self,
        event: &gpui_kit::ModifiersChangedEvent,
        window: &mut gpui_kit::Window,
        cx: &mut Context<Self>,
    ) {
        let sides = window.modifier_sides();
        let modifiers = event.modifiers;
        let right_alt_alone = sides.right.alt
            && !sides.left.alt
            && !modifiers.control
            && !modifiers.shift
            && !modifiers.platform
            && !modifiers.function;
        let fn_alone = modifiers.function
            && !modifiers.alt
            && !modifiers.control
            && !modifiers.shift
            && !modifiers.platform;
        let active_key = self.voice.read(cx).hold_key();

        match active_key {
            None if right_alt_alone || fn_alone => {
                let key = if fn_alone {
                    HoldKey::Fn
                } else {
                    HoldKey::RightAlt
                };
                let target = self.typing_into(window, cx);
                self.voice
                    .update(cx, |voice, cx| voice.begin_hold(key, target, cx));
            }
            Some(HoldKey::RightAlt) if !modifiers.alt => {
                self.voice.update(cx, |voice, cx| voice.end_hold(cx));
            }
            Some(HoldKey::Fn) if !modifiers.function => {
                self.voice.update(cx, |voice, cx| voice.end_hold(cx));
            }
            Some(HoldKey::RightAlt) if !right_alt_alone => {
                self.voice.update(cx, |voice, cx| voice.abandon_hold(cx));
            }
            Some(HoldKey::Fn) if !fn_alone => {
                self.voice.update(cx, |voice, cx| voice.abandon_hold(cx));
            }
            _ => {}
        }
    }

    /// What holds the keyboard for dictation: a terminal, or a chat's draft.
    fn typing_into(&self, window: &gpui_kit::Window, cx: &gpui_kit::App) -> Option<Target> {
        if let Some(id) = crate::terminal::focused(self) {
            return Some(Target::Terminal(id));
        }
        let focused = |draft: &Entity<gpui_kit::component::input::TextareaState>| {
            gpui_kit::Focusable::focus_handle(draft.read(cx), cx).is_focused(window)
        };
        self.composers().find_map(|(owner, composing)| {
            focused(&composing.draft).then(|| Target::Chat(owner.to_owned()))
        })
    }

    pub fn dictated(
        &mut self,
        heard: &Heard,
        window: &mut gpui_kit::Window,
        cx: &mut Context<Self>,
    ) {
        match heard {
            Heard::Say(said) => window.push_notification(said.clone(), cx),
            Heard::Started { take, target } => {
                self.open_core_dictation_session(*take, target.as_ref(), cx)
            }
            Heard::Unused(session_id) => CoreTarget::here(&self.asks)
                .call_quietly::<rpc::VoiceDictationStop>(VoiceDictationStopParams {
                    session_id: session_id.clone(),
                    cancel: true,
                    polish: Some(false),
                    draft_context: None,
                    transcript_override: None,
                }),
            Heard::Words {
                take,
                target,
                raw_text,
                core_session_id,
            } => {
                let (take, target) = (*take, target.clone());
                let raw_text = raw_text.clone();
                let draft_context = match &target {
                    Some(Target::Chat(owner)) => self
                        .composing(owner)
                        .map(|c| c.draft.read(cx).value().to_string())
                        .filter(|s| !s.trim().is_empty()),
                    _ => None,
                };
                if let Some(session_id) = core_session_id.clone() {
                    let req = CoreTarget::here(&self.asks)
                        .request_typed::<rpc::VoiceDictationStop>(VoiceDictationStopParams {
                            session_id,
                            cancel: false,
                            polish: None,
                            draft_context,
                            transcript_override: Some(raw_text.clone()),
                        });
                    cx.spawn_in(window, async move |this, cx| {
                        let final_text = match req.await {
                            Ok(result) if !result.polished_text.trim().is_empty() => {
                                result.polished_text
                            }
                            _ => raw_text,
                        };
                        let _ = this.update_in(cx, |bench, window, cx| {
                            bench.deliver_dictation(take, target, final_text, window, cx);
                        });
                    })
                    .detach();
                } else {
                    self.deliver_dictation(take, target, raw_text, window, cx);
                }
            }
        }
    }

    fn deliver_dictation(
        &mut self,
        take: u64,
        target: Option<Target>,
        text: String,
        window: &mut gpui_kit::Window,
        cx: &mut Context<Self>,
    ) {
        let mut send_after = None;
        if let Some(Target::Chat(owner)) = &target {
            let Some(send) = self.voice.update(cx, |voice, _| voice.cleaned(take)) else {
                return;
            };
            send_after = send;
            self.redraw_composer(owner, cx);
        }
        // If a live call is currently active on this chat and not muted, also reflect the turn in
        // live call captions.
        if let Some(Target::Chat(ref agent)) = target {
            if self.live_call.read(cx).matches_agent(agent, false) {
                if let Some(params) = self
                    .live_call
                    .update(cx, |call, cx| call.record_user_turn(text.clone(), cx))
                {
                    if !params.session_id.starts_with("pending-") {
                        CoreTarget::here(&self.asks).call_quietly::<rpc::VoiceDuetUpdate>(params);
                    }
                }
            }
        }
        match target {
            Some(Target::Chat(owner)) => {
                let Some(draft) = self
                    .composing(&owner)
                    .map(|composing| composing.draft.clone())
                else {
                    return self.copy_dictation(&text, window, cx);
                };
                draft.update(cx, |draft, cx| {
                    let caret = draft.selected_range().start;
                    let spaced = (draft.value().get(..caret).unwrap_or_default())
                        .chars()
                        .next_back()
                        .is_none_or(char::is_whitespace);
                    let words = if spaced {
                        text.clone()
                    } else {
                        format!(" {text}")
                    };
                    draft.replace(words, window, cx);
                });
                if owner == crate::thoughts::OWNER {
                    self.thoughts.dictated = true;
                }
                if let Some(steer) = send_after {
                    self.send(&owner, steer, window, cx);
                }
            }
            Some(Target::Terminal(id)) => {
                if !crate::terminal::type_text(self, id, text.clone(), cx) {
                    self.copy_dictation(&text, window, cx);
                }
            }
            None => self.copy_dictation(&text, window, cx),
        }
    }

    fn copy_dictation(&self, text: &str, window: &mut gpui_kit::Window, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text.to_owned()));
        window.push_notification(
            t!("No agent or terminal had focus, so the dictation was copied to the clipboard."),
            cx,
        );
    }
}

/// A chat's mic, a view of its own so it comes and goes with dictation's support without the
/// transcript being drawn again.
pub struct MicButton {
    voice: Entity<Dictation>,
    toggle: Act,
    _heard: Subscription,
}

impl MicButton {
    pub fn new(voice: Entity<Dictation>, toggle: Act, cx: &mut Context<Self>) -> Self {
        let heard = cx.observe(&voice, |_, _, cx| cx.notify());
        MicButton {
            voice,
            toggle,
            _heard: heard,
        }
    }
}

impl Render for MicButton {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.voice.read(cx).has_mic() {
            return div().into_any_element();
        }
        let toggle = self.toggle.clone();
        let label = t!("Dictate · hold Fn or right ⌥");
        crate::ui::IconButton::new("composer-dictate", crate::icons::Icon::Mic, label)
            .glyph(16.)
            .width(31.)
            .on_click(move |_, window, cx| toggle(window, cx))
            .into_any_element()
    }
}

/// A film's stand-in for the microphone and the Core: what dictation into the composer with the
/// keyboard, or a live call with the chat in front, shows for the words of a `voice` step.
#[cfg(feature = "drive")]
pub fn stage(
    bench: &mut crate::workbench::Workbench,
    step: &[String],
    window: &Window,
    cx: &mut Context<crate::workbench::Workbench>,
) -> Result<(), String> {
    use sikemux_view::voice::VoiceCallPhase;

    use crate::workbench::PartSet;

    let word = |at: usize| step.get(at).map(String::as_str);
    let front = bench.agent();
    match word(0) {
        Some("dictate") => {
            let words: SharedString = word(1).unwrap_or_default().to_owned().into();
            let owner = match bench.typing_into(window, cx) {
                Some(Target::Chat(owner)) => owner,
                _ => front.ok_or("voice dictate needs a composer")?.id,
            };
            bench.voice.update(cx, |voice, cx| {
                voice.phase = Phase::Listening;
                voice.target = Some(Target::Chat(owner));
                voice.recording = true;
                voice.speech = match words.is_empty() {
                    true => Speech::default(),
                    false => Speech::staged(),
                };
                voice.partial = words;
                voice.polish_enabled = true;
                voice.started_at = Instant::now().checked_sub(Duration::from_secs(12));
                cx.notify();
            });
        }
        Some("cleaning") => bench.voice.update(cx, |voice, cx| {
            voice.phase = Phase::Transcribing;
            voice.recording = false;
            voice.speech = Speech::default();
            cx.notify();
        }),
        Some("off") => bench.voice.update(cx, |voice, cx| {
            voice.settle(Phase::Ready, cx);
            cx.notify();
        }),
        Some("call") => {
            let front = front.ok_or("voice call needs a chat in front")?;
            let staged = match word(1) {
                Some("listening") => call::Staged::Phase(VoiceCallPhase::Listening),
                Some("thinking") => call::Staged::Phase(VoiceCallPhase::Thinking),
                Some("speaking") => call::Staged::Phase(VoiceCallPhase::Speaking),
                Some("barge") => call::Staged::Phase(VoiceCallPhase::BargeIn),
                Some("muted") => call::Staged::Phase(VoiceCallPhase::Muted),
                Some("minimized") => call::Staged::Minimized(true),
                Some("open") => call::Staged::Minimized(false),
                Some("says") => call::Staged::Says {
                    who: word(2).unwrap_or_default().to_owned(),
                    now: word(3).unwrap_or_default().to_owned(),
                    before: word(4).map(str::to_owned),
                },
                Some("end") => call::Staged::End,
                other => {
                    return Err(format!(
                        "no call state called {}",
                        other.unwrap_or_default()
                    ))
                }
            };
            let name = match front.handle() {
                Some(handle) => format!("@{handle}"),
                None if front.chief => "@Chief".to_owned(),
                None => front.title.clone(),
            };
            let status = word(2).filter(|_| matches!(staged, call::Staged::Phase(_)));
            bench.live_call.update(cx, |live, cx| {
                live.stage(
                    front.id.clone(),
                    name,
                    staged,
                    status.map(str::to_owned),
                    cx,
                )
            });
            bench.parts.redraw_set(PartSet::AGENTS | PartSet::STAGE, cx);
        }
        other => {
            return Err(format!(
                "no voice step called {}",
                other.unwrap_or_default()
            ))
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "voice_tests.rs"]
mod tests;
