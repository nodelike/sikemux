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
    /// Raw words ready for Core contextual cleanup + delivery (chat, terminal, or clipboard).
    Words {
        target: Option<Target>,
        raw_text: String,
        core_session_id: Option<String>,
    },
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
    last_chat: Option<String>,
    partial: SharedString,
    recording: bool,
    hold_key: Option<HoldKey>,
    starting: Option<Task<()>>,
    /// The chat whose message goes once the words are in, and whether it steers.
    send_after: Option<(String, bool)>,
    /// Active Core unified dictation session for glossary extraction + contextual polish.
    core_session_id: Option<String>,
    polish_enabled: bool,
    started_at: Option<Instant>,
    /// When words were being heard, for the strip of bars under them.
    speech: Speech,
    /// Words that are in and wait on the Core to clean them up before they reach a chat's draft.
    cleaning: Option<Cleaning>,
    _heard: Option<Task<()>>,
}

struct Cleaning {
    agent: String,
    words: SharedString,
    started_at: Option<Instant>,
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
                *self = Dictation::default();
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

    pub fn set_core_session(
        &mut self,
        session_id: String,
        polish_enabled: bool,
        cx: &mut Context<Self>,
    ) {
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
            VoiceEvent::Listening if self.phase == Phase::Ready => {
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
            VoiceEvent::Transcript { text } => {
                self.phase = Phase::Ready;
                self.deliver(text.clone(), cx);
                self.started_at = None;
            }
            VoiceEvent::Cancelled => self.settle(Phase::Ready),
            VoiceEvent::Exited => {
                self.settle(Phase::Off);
                self.reason =
                    Some(t!("The voice helper stopped. Hold Fn or right ⌥ to restart it.").into());
            }
            VoiceEvent::Error { reason, message } => {
                let message: SharedString = message.clone().into();
                let lost = reason.stops_dictation();
                self.settle(if lost { Phase::Off } else { Phase::Ready });
                if lost {
                    (self.downloading, self.reason) = (None, Some(message.clone()));
                }
                if *reason == Reason::Offline {
                    self.waiting_for_network = true;
                }
                cx.emit(Heard::Say(message));
            }
            VoiceEvent::Listening | VoiceEvent::Partial { .. } => return,
        }
        cx.notify();
    }

    /// Back to `phase` with nothing on its way.
    fn settle(&mut self, phase: Phase) {
        (self.phase, self.recording) = (phase, false);
        (self.target, self.partial, self.send_after) = (None, SharedString::default(), None);
        self.core_session_id = None;
        self.started_at = None;
    }

    fn deliver(&mut self, raw_text: String, cx: &mut Context<Self>) {
        let target = self.target.take();
        let core_session_id = self.core_session_id.take();
        self.partial = SharedString::default();
        if !raw_text.is_empty() {
            if let (Some(Target::Chat(agent)), Some(_)) = (&target, &core_session_id) {
                self.cleaning = Some(Cleaning {
                    agent: agent.clone(),
                    words: raw_text.clone().into(),
                    started_at: self.started_at,
                });
            }
            cx.emit(Heard::Words {
                target,
                raw_text,
                core_session_id,
            });
        }
    }

    /// The Core is done with the words on their way to `agent`'s draft; whether they are still
    /// wanted there, which they are not once discarded.
    pub fn cleaned(&mut self, agent: &str, cx: &mut Context<Self>) -> bool {
        let wanted = (self.cleaning.as_ref()).is_some_and(|cleaning| cleaning.agent == agent);
        if wanted {
            self.cleaning = None;
            cx.notify();
        }
        wanted
    }

    /// Takes the chat whose message waits on the words just delivered into it.
    pub fn take_send_after(&mut self, agent: &str) -> Option<bool> {
        let (waiting, steer) = self.send_after.take()?;
        (waiting == agent).then_some(steer)
    }

    fn start_when_ready(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(voice) = &self.voice else {
            return false;
        };
        let started = match self.phase {
            Phase::Ready => {
                self.recording = true;
                self.started_at = Some(Instant::now());
                self.speech = Speech::default();
                self.polish_enabled = true;
                match voice.start() {
                    Ok(()) => true,
                    Err(error) => {
                        self.settle(Phase::Ready);
                        cx.emit(Heard::Say(error.into()));
                        false
                    }
                }
            }
            Phase::Off => {
                self.target = None;
                cx.emit(Heard::Say(
                    t!("Loading the speech model. Try again in a moment.").into(),
                ));
                self.prepare(cx);
                false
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
                false
            }
            _ => {
                self.target = None;
                false
            }
        };
        cx.notify();
        started
    }

    /// The mic in `agent`'s composer: first click listens, next click finishes & cleans up.
    /// Returns `(turned_on_from_off, started_recording)`.
    pub fn toggle(&mut self, agent: &str, cx: &mut Context<Self>) -> (bool, bool) {
        if self.voice.is_none() {
            return (true, false);
        }
        if self.recording {
            self.finish(cx);
            return (false, false);
        }
        if self.starting.is_none() && self.phase != Phase::Transcribing {
            self.target = Some(Target::Chat(agent.to_owned()));
            self.last_chat = Some(agent.to_owned());
            let started = self.start_when_ready(cx);
            return (false, started);
        }
        (false, false)
    }

    /// Discards the dictation going on, and words the Core is still cleaning up, without
    /// changing the draft.
    pub fn discard(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let session = self.core_session_id.take();
        self.hold_key = None;
        self.starting = None;
        self.recording = false;
        self.target = None;
        self.partial = SharedString::default();
        self.send_after = None;
        self.started_at = None;
        self.cleaning = None;
        if self.phase == Phase::Listening || self.phase == Phase::Transcribing {
            self.phase = Phase::Ready;
        }
        if let Some(voice) = &self.voice {
            let _ = voice.cancel();
        }
        cx.notify();
        session
    }

    /// Stops recording and inserts cleaned text into the draft (without sending).
    pub fn keep_in_draft(&mut self, cx: &mut Context<Self>) {
        self.send_after = None;
        if self.recording {
            self.finish(cx);
        }
    }

    /// Hold-to-talk (Fn or right ⌥) went down on its own.
    fn begin_hold(
        &mut self,
        key: HoldKey,
        target: Option<Target>,
        on_started: Rc<dyn Fn(&mut App)>,
        cx: &mut Context<Self>,
    ) {
        if self.voice.is_none()
            || self.starting.is_some()
            || self.recording
            || self.phase == Phase::Transcribing
        {
            return;
        }
        if let Some(Target::Chat(id)) = &target {
            self.last_chat = Some(id.clone());
        }
        (self.hold_key, self.target) = (Some(key), target);
        self.starting = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(START_DELAY).await;
            let started = this
                .update(cx, |this, cx| {
                    this.starting = None;
                    this.start_when_ready(cx)
                })
                .unwrap_or(false);
            if started {
                cx.update(|cx| on_started(cx));
            }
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
        if !self.recording {
            return;
        }
        self.recording = false;
        (self.target, self.partial) = (None, SharedString::default());
        self.core_session_id = None;
        self.started_at = None;
        if let Some(voice) = &self.voice {
            let _ = voice.cancel();
        }
        cx.notify();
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

    /// Stops dictating into `agent`'s chat so what was said goes into its draft, and has
    /// its message sent once it has; whether words are on their way.
    pub fn send_after_words(&mut self, agent: &str, steer: bool, cx: &mut Context<Self>) -> bool {
        if !(self.writes_into(agent) || self.cleans_for(agent).is_some()) {
            return false;
        }
        if self.recording {
            self.finish(cx);
        }
        self.send_after = Some((agent.to_owned(), steer));
        true
    }

    fn cleans_for(&self, agent: &str) -> Option<&Cleaning> {
        (self.cleaning.as_ref()).filter(|cleaning| cleaning.agent == agent)
    }

    fn writes_into(&self, agent: &str) -> bool {
        matches!(&self.target, Some(Target::Chat(into)) if into == agent)
            && (self.recording || self.phase == Phase::Transcribing)
    }

    /// Whether there is a mic to show: dictation runs on this Mac.
    pub fn has_mic(&self) -> bool {
        self.phase != Phase::Unsupported && cfg!(target_os = "macos")
    }

    /// When words were being heard, while they are spoken into `agent`'s chat.
    pub fn speech_into(&self, agent: &str) -> Option<&Speech> {
        (self.recording && self.writes_into(agent)).then_some(&self.speech)
    }

    /// What `agent`'s composer shows in place of its draft and its bar while words are spoken
    /// into it, and while they are cleaned up on their way to the draft.
    pub fn inline_for(
        &self,
        agent: &str,
        on_discard: dictation::Act,
        on_keep: dictation::Act,
        on_send: dictation::Act,
    ) -> Option<InlineDictation> {
        let acts = dictation::Acts {
            on_discard,
            on_keep,
            on_send,
        };
        if self.writes_into(agent) {
            return Some(InlineDictation {
                heard: self.partial.clone(),
                cleaning: !self.recording,
                polish: self.polish_enabled,
                started_at: self.started_at,
                speech: self.speech.clone(),
                acts,
            });
        }
        self.cleans_for(agent).map(|cleaning| InlineDictation {
            heard: cleaning.words.clone(),
            cleaning: true,
            polish: self.polish_enabled,
            started_at: cleaning.started_at,
            speech: Speech::default(),
            acts,
        })
    }

    /// The chat whose composer should redraw when dictation changes or settles.
    pub fn affected_chat(&self) -> Option<&str> {
        match &self.target {
            Some(Target::Chat(id)) => Some(id.as_str()),
            _ => self.last_chat.as_deref(),
        }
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

    /// Opens a Core unified dictation session so glossary extraction and contextual polish run
    /// automatically when speech finishes.
    pub fn open_core_dictation_session(&self, agent_id: Option<String>, cx: &mut Context<Self>) {
        let project = agent_id
            .as_deref()
            .and_then(|id| self.agent_by_id(id))
            .map(|row| row.project)
            .or_else(|| {
                self.project()
                    .map(|p| p.path.to_string_lossy().into_owned())
            });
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
                    voice.set_core_session(session.session_id, polish_enabled, cx);
                });
            }
        })
        .detach();
    }

    pub fn discard_dictation(&mut self, cx: &mut Context<Self>) {
        if let Some(session_id) = self.voice.update(cx, |voice, cx| voice.discard(cx)) {
            CoreTarget::here(&self.asks).call_quietly::<rpc::VoiceDictationStop>(
                VoiceDictationStopParams {
                    session_id,
                    cancel: true,
                    polish: Some(false),
                    draft_context: None,
                    transcript_override: None,
                },
            );
        }
    }

    pub fn keep_dictation(&mut self, cx: &mut Context<Self>) {
        self.voice.update(cx, |voice, cx| voice.keep_in_draft(cx));
    }

    pub fn send_dictation(&mut self, agent: &str, cx: &mut Context<Self>) {
        self.voice
            .update(cx, |voice, cx| voice.send_after_words(agent, false, cx));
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
                let agent_for_core = match &target {
                    Some(Target::Chat(agent)) => Some(agent.clone()),
                    _ => self.agent().map(|row| row.id),
                };
                let this = cx.weak_entity();
                let on_started: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
                    this.update(cx, |bench, cx| {
                        bench.open_core_dictation_session(agent_for_core.clone(), cx);
                    })
                    .ok();
                });
                self.voice.update(cx, |voice, cx| {
                    voice.begin_hold(key, target, on_started, cx)
                });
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
            Heard::Words {
                target,
                raw_text,
                core_session_id,
            } => {
                let target = target.clone();
                let raw_text = raw_text.clone();
                let draft_context = match &target {
                    Some(Target::Chat(agent)) => self
                        .composing(agent)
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
                            let wanted = match &target {
                                Some(Target::Chat(agent)) => {
                                    (bench.voice).update(cx, |voice, cx| voice.cleaned(agent, cx))
                                }
                                _ => true,
                            };
                            if wanted {
                                bench.deliver_cleaned_dictation(target, final_text, window, cx);
                            }
                        });
                    })
                    .detach();
                } else {
                    self.deliver_cleaned_dictation(target, raw_text, window, cx);
                }
            }
        }
    }

    fn deliver_cleaned_dictation(
        &mut self,
        target: Option<Target>,
        text: String,
        window: &mut gpui_kit::Window,
        cx: &mut Context<Self>,
    ) {
        if text.trim().is_empty() {
            return;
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
            Some(Target::Chat(agent)) => {
                let Some(draft) = self
                    .composing(&agent)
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
                if agent == crate::thoughts::OWNER {
                    self.thoughts.dictated = true;
                }
                let steer = self
                    .voice
                    .update(cx, |voice, _| voice.take_send_after(&agent));
                if let Some(steer) = steer {
                    self.send(&agent, steer, window, cx);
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
                voice.last_chat = Some(owner.clone());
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
            voice.settle(Phase::Ready);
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
