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
/// Pause after the last recognized word change before finalizing a hands-free live call turn.
const LIVE_TURN_SILENCE: Duration = Duration::from_millis(1_400);
/// Recycle silent live-call buffers well before the helper's 5-minute recording cap.
const LIVE_IDLE_RECYCLE: Duration = Duration::from_secs(45);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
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
    LiveCall(Option<String>),
}

/// Outcome of requesting hands-free microphone capture for a Live Call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiveStart {
    Started,
    NeedsEnable,
    Preparing(SharedString),
    Failed(SharedString),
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
    /// Streaming partial utterance heard during an active Live Call.
    LivePartial(String),
    /// Finalized utterance from a Live Call turn, ready for Core polish and agent dispatch.
    LiveTurn {
        agent_id: Option<String>,
        raw_text: String,
        core_session_id: Option<String>,
    },
    /// The voice helper became ready while a Live Call was waiting to listen.
    LiveReady,
    /// The voice helper failed or exited during a Live Call.
    LiveFailed {
        fatal: bool,
        message: SharedString,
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
    /// Window that initiated the current hold-to-talk gesture, so another window losing focus
    /// cannot cancel it.
    target_window: Option<gpui_kit::WindowId>,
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
    /// Agent id waiting for the helper to become ready before starting live-call capture.
    live_call_pending: Option<Option<String>>,
    /// Hands-free silence endpointing or idle-buffer recycle timer for live-call capture.
    live_endpoint: Option<Task<()>>,
    /// True while intentionally recycling a silent live-call buffer before the 5-minute cap.
    live_recycling: bool,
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
                (self.phase, self.downloading, self.reason) = (Phase::Ready, None, None);
                if self.live_call_pending.is_some() {
                    cx.emit(Heard::LiveReady);
                }
            }
            VoiceEvent::Listening if self.recording && self.phase == Phase::Ready => {
                self.phase = Phase::Listening;
                self.partial = SharedString::default();
                self.started_at = Some(Instant::now());
                self.speech = Speech::default();
                if matches!(self.target, Some(Target::LiveCall(_))) && self.recording {
                    self.arm_live_idle_recycle(cx);
                }
            }
            VoiceEvent::Partial { text }
                if matches!(self.phase, Phase::Listening | Phase::Transcribing) =>
            {
                let changed = self.partial.as_ref() != text.as_str();
                self.partial = text.clone().into();
                self.speech.hear();
                if self.recording && matches!(self.target, Some(Target::LiveCall(_))) {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() && changed {
                        cx.emit(Heard::LivePartial(trimmed.to_owned()));
                        self.arm_live_endpoint(cx);
                    }
                }
            }
            VoiceEvent::Transcript { text }
                if matches!(self.phase, Phase::Listening | Phase::Transcribing) =>
            {
                let next = self.next.take();
                self.deliver(text.clone(), cx);
                if let Some(owner) = next {
                    self.listen_to(owner, cx);
                } else if self.live_call_pending.is_some() {
                    cx.emit(Heard::LiveReady);
                }
            }
            VoiceEvent::Cancelled => {
                // Ignore a late Cancelled from a previous turn when a fresh start is already queued.
                if self.recording && self.phase == Phase::Ready && !self.live_recycling {
                    return;
                }
                let recycle = std::mem::take(&mut self.live_recycling);
                let pending = self.live_call_pending.is_some();
                if self.is_going() || recycle {
                    self.settle(Phase::Ready, cx);
                }
                if recycle || pending {
                    cx.emit(Heard::LiveReady);
                }
            }
            VoiceEvent::Exited => {
                let was_live = matches!(self.target, Some(Target::LiveCall(_)))
                    || self.live_call_pending.is_some();
                self.live_call_pending = None;
                self.settle(Phase::Off, cx);
                let message: SharedString = if was_live {
                    t!("The voice helper stopped unexpectedly.").into()
                } else {
                    t!("The voice helper stopped. Hold Fn or right ⌥ to restart it.").into()
                };
                self.reason = Some(message.clone());
                if was_live {
                    cx.emit(Heard::LiveFailed {
                        fatal: true,
                        message,
                    });
                }
            }
            VoiceEvent::Error { reason, message } => {
                let was_live = matches!(self.target, Some(Target::LiveCall(_)))
                    || self.live_call_pending.is_some();
                let message: SharedString = message.clone().into();
                let lost = reason.stops_dictation();
                self.live_call_pending = None;
                self.settle(if lost { Phase::Off } else { Phase::Ready }, cx);
                if lost {
                    (self.downloading, self.reason) = (None, Some(message.clone()));
                }
                if *reason == Reason::Offline {
                    self.waiting_for_network = true;
                }
                if was_live {
                    let fatal = matches!(
                        reason,
                        Reason::Microphone | Reason::Models | Reason::Audio | Reason::Offline
                    );
                    cx.emit(Heard::LiveFailed { fatal, message });
                } else {
                    cx.emit(Heard::Say(message));
                }
            }
            // Late news of a dictation already discarded.
            VoiceEvent::Listening | VoiceEvent::Partial { .. } | VoiceEvent::Transcript { .. } => {
                return
            }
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
        self.live_endpoint = None;
        self.live_recycling = false;
        if let Some(Target::Chat(owner)) = self.target.take() {
            self.last = Some(owner);
        }
        self.target_window = None;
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

    fn arm_live_endpoint(&mut self, cx: &mut Context<Self>) {
        self.live_endpoint = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LIVE_TURN_SILENCE).await;
            let _ = this.update(cx, |this, cx| {
                if this.recording
                    && matches!(this.target, Some(Target::LiveCall(_)))
                    && !this.partial.trim().is_empty()
                {
                    this.live_endpoint = None;
                    this.finish(cx);
                }
            });
        }));
    }

    fn arm_live_idle_recycle(&mut self, cx: &mut Context<Self>) {
        self.live_endpoint = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LIVE_IDLE_RECYCLE).await;
            let _ = this.update(cx, |this, cx| {
                if this.recording
                    && matches!(this.target, Some(Target::LiveCall(_)))
                    && this.partial.trim().is_empty()
                {
                    this.live_endpoint = None;
                    this.live_recycling = true;
                    if let Some(voice) = &this.voice {
                        let _ = voice.cancel();
                    }
                    cx.notify();
                }
            });
        }));
    }

    fn deliver(&mut self, raw_text: String, cx: &mut Context<Self>) {
        if let Some(Target::LiveCall(agent_id)) = &self.target {
            let agent_id = agent_id.clone();
            let core_session_id = self.core_session_id.take();
            self.settle(Phase::Ready, cx);
            cx.emit(Heard::LiveTurn {
                agent_id,
                raw_text,
                core_session_id,
            });
            return;
        }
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

    /// Starts hands-free microphone capture for an active Live Call.
    pub fn start_live_call(
        &mut self,
        agent_id: Option<String>,
        cx: &mut Context<Self>,
    ) -> LiveStart {
        if self.voice.is_none() {
            if !cfg!(target_os = "macos") {
                return LiveStart::Failed(
                    t!("Live voice capture is currently available on Apple Silicon Macs.").into(),
                );
            }
            self.live_call_pending = Some(agent_id);
            return LiveStart::NeedsEnable;
        }
        if self.phase == Phase::Unsupported {
            let reason = self
                .reason
                .clone()
                .unwrap_or_else(|| t!("Voice capture is not supported on this host.").into());
            return LiveStart::Failed(reason);
        }
        if matches!(self.target, Some(Target::LiveCall(_))) && self.recording {
            self.target = Some(Target::LiveCall(agent_id));
            return LiveStart::Started;
        }
        // Cancel any composer or terminal dictation before claiming the mic for a Live Call.
        if self.is_going() || self.starting.is_some() || self.target.is_some() {
            self.starting = None;
            self.cancel(cx);
        }
        match self.phase {
            Phase::Ready => {
                self.take += 1;
                self.target = Some(Target::LiveCall(agent_id));
                self.recording = true;
                self.started_at = Some(Instant::now());
                self.speech = Speech::default();
                self.partial = SharedString::default();
                self.polish_enabled = true;
                self.live_call_pending = None;
                self.live_recycling = false;
                let result = self
                    .voice
                    .as_ref()
                    .map(Voice::start)
                    .unwrap_or_else(|| Err("Voice helper is not initialized.".to_owned()));
                match result {
                    Ok(()) => {
                        self.arm_live_idle_recycle(cx);
                        cx.emit(Heard::Started {
                            take: self.take,
                            target: self.target.clone(),
                        });
                        cx.notify();
                        LiveStart::Started
                    }
                    Err(error) => {
                        self.settle(Phase::Ready, cx);
                        cx.notify();
                        LiveStart::Failed(error.into())
                    }
                }
            }
            Phase::Off => {
                self.live_call_pending = Some(agent_id);
                self.prepare(cx);
                match self.phase {
                    Phase::Unsupported | Phase::Off => {
                        self.live_call_pending = None;
                        let reason = self.reason.clone().unwrap_or_else(|| {
                            t!("Could not initialize the speech model for live call.").into()
                        });
                        LiveStart::Failed(reason)
                    }
                    _ => LiveStart::Preparing(t!("Loading the speech model…").into()),
                }
            }
            Phase::Preparing => {
                self.live_call_pending = Some(agent_id);
                let said = match self.downloading {
                    Some(fraction) => t!(
                        "Downloading speech model ({percent}%)…",
                        percent = (fraction * 100.).round()
                    ),
                    None => t!("Loading the speech model…").to_owned(),
                };
                LiveStart::Preparing(said.into())
            }
            Phase::Listening | Phase::Transcribing => {
                self.live_call_pending = Some(agent_id);
                LiveStart::Preparing(t!("Finishing previous transcription…").into())
            }
            Phase::Unsupported => LiveStart::Failed(
                self.reason
                    .clone()
                    .unwrap_or_else(|| t!("Voice capture is not supported on this host.").into()),
            ),
        }
    }

    /// Stops hands-free microphone capture for a Live Call without disturbing composer dictation.
    pub fn stop_live_call(&mut self, cx: &mut Context<Self>) {
        self.live_call_pending = None;
        self.live_endpoint = None;
        self.live_recycling = false;
        if !matches!(self.target, Some(Target::LiveCall(_))) {
            return;
        }
        self.cancel(cx);
    }

    /// Finalizes any in-progress spoken words during a Live Call immediately instead of waiting
    /// for the silence timeout.
    pub fn commit_live_turn(&mut self, cx: &mut Context<Self>) -> bool {
        if self.recording
            && matches!(self.target, Some(Target::LiveCall(_)))
            && !self.partial.trim().is_empty()
        {
            self.live_endpoint = None;
            self.finish(cx);
            return true;
        }
        false
    }

    /// Whether microphone capture is currently active for a Live Call.
    pub fn is_live_call_capturing(&self) -> bool {
        self.recording && matches!(self.target, Some(Target::LiveCall(_)))
    }

    /// Speech timing for the active Live Call orb.
    pub fn live_call_speech(&self) -> Option<&Speech> {
        self.is_live_call_capturing().then_some(&self.speech)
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
        if matches!(self.target, Some(Target::LiveCall(_))) {
            return false;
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
    fn begin_hold(
        &mut self,
        key: HoldKey,
        target: Option<Target>,
        window_id: gpui_kit::WindowId,
        cx: &mut Context<Self>,
    ) {
        if self.voice.is_none() || self.starting.is_some() || self.is_going() {
            return;
        }
        (self.hold_key, self.target, self.target_window) = (Some(key), target, Some(window_id));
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
            self.target_window = None;
        }
        if self.recording {
            self.cancel(cx);
        }
    }

    /// Cancels hold-to-talk only when initiated by `window_id`.
    pub fn abandon_hold_for(&mut self, window_id: gpui_kit::WindowId, cx: &mut Context<Self>) {
        if self.target_window.is_some_and(|owner| owner != window_id) {
            return;
        }
        self.abandon_hold(cx);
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
            Some(Target::LiveCall(Some(agent_id))) => self.agent_by_id(agent_id),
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
                let window_id = window.window_handle().window_id();
                self.voice
                    .update(cx, |voice, cx| voice.begin_hold(key, target, window_id, cx));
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
            Heard::LivePartial(text) => self.on_live_call_partial(text.clone(), cx),
            Heard::LiveTurn {
                agent_id,
                raw_text,
                core_session_id,
            } => self.on_live_call_turn(
                agent_id.clone(),
                raw_text.clone(),
                core_session_id.clone(),
                window,
                cx,
            ),
            Heard::LiveReady => self.on_live_call_voice_ready(cx),
            Heard::LiveFailed { fatal, message } => {
                self.on_live_call_voice_failed(*fatal, message.clone(), window, cx)
            }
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
        if let Some(Target::Chat(ref owner)) = target {
            let agent = self.written_to(owner);
            if self.live_call.read(cx).matches_agent(agent, false) {
                let (baseline, loaded) = self.chats.open.get(agent).map_or((None, false), |chat| {
                    (
                        chat.latest_assistant_reply(cx)
                            .map(|(reply_id, _)| reply_id),
                        chat.has_snapshot(),
                    )
                });
                if let Some(params) = self.live_call.update(cx, |call, cx| {
                    call.record_user_turn(text.clone(), baseline, loaded, cx)
                }) {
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
            Some(Target::LiveCall(_)) => {}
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
    slim: bool,
    _heard: Subscription,
}

impl MicButton {
    /// `slim` for the mic of a slim composer, which no backdrop shows through.
    pub fn new(voice: Entity<Dictation>, toggle: Act, slim: bool, cx: &mut Context<Self>) -> Self {
        let heard = cx.observe(&voice, |_, _, cx| cx.notify());
        MicButton {
            voice,
            toggle,
            slim,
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
        let thin = !self.slim && crate::see_through::chat_boxes_thin(crate::theme::Tokens::get(cx));
        let label = t!("Dictate · hold Fn or right ⌥");
        crate::ui::IconButton::new("composer-dictate", crate::icons::Icon::Mic, label)
            .glyph(16.)
            .width(31.)
            .quiet(!thin)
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
