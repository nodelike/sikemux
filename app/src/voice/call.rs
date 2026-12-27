//! Live two-way Voice Call state, floating right-docked Live Call card, the call bar a
//! minimized call leaves across the top of the stage, one-tap composer Live Call button, and agent
//! rail `Live` badge.

use std::rc::Rc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::WindowExt;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, AsyncApp, ClickEvent, Context, Entity, EventEmitter, FontWeight,
    HighlightStyle, Hsla, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, StyledText, Subscription, WeakEntity, Window,
};
use sikemux_calls::call;
use sikemux_calls::chat::PromptChatParams;
use sikemux_calls::chief::OpenChiefParams;
use sikemux_calls::voice::{
    VoiceDictationStopParams, VoiceDuetStartParams, VoiceDuetStopParams, VoiceDuetUpdateParams,
};
use sikemux_view::prefs::PreferenceChange;
use sikemux_view::voice::{format_spoken_reply, VoiceCallPhase, VoiceCallSnapshot, VoiceTone};

use crate::core::Target;
use crate::icons::Icon;
use crate::theme::{
    self, Tokens, SPACE_0, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, SPACE_4, TEXT_2XS,
    TEXT_2XS_H, TEXT_SM, TEXT_XS, TEXT_XS_H,
};
use crate::ui::{self, clock, Clicks, IconButton};
use crate::voice::orb::{self, format_elapsed_ms, waveform_bars, Orb, Speech};
use crate::voice::{Dictation, LiveStart};
use crate::workbench::Workbench;

const DEFAULT_MAX_SPOKEN_WORDS: usize = 90;

pub type Act = Rc<dyn Fn(&mut Window, &mut App)>;

/// Events emitted by `LiveCall` for `Workbench` to react to (toasts, summary saving).
pub enum CallEvent {
    Ended {
        agent_id: Option<String>,
        agent_name: String,
        duration_ms: u64,
        turns: u32,
        save_to_chat: bool,
    },
    Notice(SharedString),
}

/// Active live voice call state owned by the window and synced bidirectionally with Core / Notch.
#[derive(Clone, Debug)]
pub struct ActiveCall {
    pub session_id: String,
    pub agent_id: Option<String>,
    pub agent_name: String,
    pub project: Option<String>,
    pub phase: VoiceCallPhase,
    pub muted: bool,
    pub captions_on: bool,
    pub minimized: bool,
    pub save_to_chat: bool,
    pub started_at: Instant,
    pub started_at_ms: u64,
    pub status_text: Option<String>,
    pub caption_prev: Option<String>,
    pub caption_now: Option<String>,
    pub speaker_now: Option<String>,
    pub turns: u32,
    pub max_spoken_words: usize,
    streaming_user_caption: bool,
    awaiting_reply: bool,
    saw_agent_running: bool,
    baseline_loaded: bool,
    last_user_text: Option<String>,
    baseline_reply_id: Option<String>,
    last_spoken_reply_id: Option<String>,
}

/// Manages macOS native speech playback for live call replies with instant barge-in cancellation.
#[derive(Default)]
struct SpeechPlayer {
    active_pid: Arc<AtomicU32>,
    generation: Arc<AtomicU64>,
}

impl SpeechPlayer {
    fn stop(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let pid = self.active_pid.swap(0, Ordering::SeqCst);
        if pid != 0 {
            sikemux_process::terminate_tree(pid, true);
        }
    }

    #[cfg(target_os = "macos")]
    fn rate_for_tone(tone: VoiceTone) -> &'static str {
        match tone {
            VoiceTone::Calm => "175",
            VoiceTone::Warm => "185",
            VoiceTone::Bright => "200",
        }
    }

    fn speak(
        &self,
        text: String,
        tone: VoiceTone,
        cx: &mut Context<LiveCall>,
        on_done: impl FnOnce(Option<VoiceDuetUpdateParams>, &mut AsyncApp) + 'static,
    ) {
        self.speak_with(
            move |generation, active_pid, epoch| {
                #[cfg(target_os = "macos")]
                run_macos_say(
                    text,
                    Self::rate_for_tone(tone),
                    generation,
                    active_pid,
                    epoch,
                );
                #[cfg(not(target_os = "macos"))]
                let _ = (text, tone, generation, active_pid, epoch);
            },
            cx,
            on_done,
        );
    }

    fn speak_with(
        &self,
        play: impl FnOnce(Arc<AtomicU64>, Arc<AtomicU32>, u64) + Send + 'static,
        cx: &mut Context<LiveCall>,
        on_done: impl FnOnce(Option<VoiceDuetUpdateParams>, &mut AsyncApp) + 'static,
    ) {
        self.stop();
        let epoch = self.generation.load(Ordering::SeqCst);
        let active_pid = Arc::clone(&self.active_pid);
        let generation = Arc::clone(&self.generation);
        cx.spawn(async move |this, cx| {
            let play_generation = Arc::clone(&generation);
            cx.background_executor()
                .spawn(async move {
                    play(play_generation, active_pid, epoch);
                })
                .await;

            if generation.load(Ordering::SeqCst) == epoch {
                // Release the LiveCall borrow before invoking on_done so callers can read/update it.
                if let Ok(params) = this.update(cx, |call, cx| call.return_to_listening(cx)) {
                    on_done(params, cx);
                }
            }
        })
        .detach();
    }
}

#[cfg(target_os = "macos")]
fn run_macos_say(
    text: String,
    rate: &'static str,
    generation: Arc<AtomicU64>,
    active_pid: Arc<AtomicU32>,
    epoch: u64,
) {
    use std::io::Write as _;

    if generation.load(Ordering::SeqCst) != epoch {
        return;
    }
    let spawned = sikemux_process::user_environment::command("/usr/bin/say")
        .args(["-r", rate, "-f", "-"])
        .stdin(sikemux_process::command::Stdio::piped())
        .stdout(sikemux_process::command::Stdio::null())
        .stderr(sikemux_process::command::Stdio::null())
        .spawn();
    let Ok(mut child) = spawned else {
        return;
    };
    let pid = child.id();
    active_pid.store(pid, Ordering::SeqCst);
    if generation.load(Ordering::SeqCst) != epoch {
        active_pid
            .compare_exchange(pid, 0, Ordering::SeqCst, Ordering::SeqCst)
            .ok();
        sikemux_process::terminate_tree(pid, true);
        let _ = child.wait();
        return;
    }
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(text.as_bytes());
    }
    let _ = child.wait();
    active_pid
        .compare_exchange(pid, 0, Ordering::SeqCst, Ordering::SeqCst)
        .ok();
}

impl Drop for SpeechPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The live call, if one is on. What moves in it is drawn by `voice::orb` from the time alone,
/// so nothing here ticks.
#[derive(Default)]
pub struct LiveCall {
    active: Option<ActiveCall>,
    player: SpeechPlayer,
}

impl EventEmitter<CallEvent> for LiveCall {}

impl LiveCall {
    pub fn active(&self) -> Option<&ActiveCall> {
        self.active.as_ref()
    }

    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// Whether a call is on and shown as its card rather than put away in the bar.
    pub fn in_card(&self) -> bool {
        self.active.as_ref().is_some_and(|call| !call.minimized)
    }

    pub fn stop_speech(&self) {
        self.player.stop();
    }

    pub fn matches_agent(&self, agent_id: &str, is_chief: bool) -> bool {
        let Some(call) = &self.active else {
            return false;
        };
        if let Some(id) = call.agent_id.as_deref() {
            return id == agent_id;
        }
        is_chief && call.agent_name.eq_ignore_ascii_case("@Chief")
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start_local(
        &mut self,
        session_id: String,
        agent_id: Option<String>,
        agent_name: String,
        project: Option<String>,
        captions_on: bool,
        save_to_chat: bool,
        baseline_reply_id: Option<String>,
        max_spoken_words: usize,
        cx: &mut Context<Self>,
    ) {
        self.player.stop();
        let agent_name = normalize_handle(&agent_name);
        self.active = Some(ActiveCall {
            session_id,
            agent_id,
            agent_name,
            project,
            phase: VoiceCallPhase::Listening,
            muted: false,
            captions_on,
            minimized: false,
            save_to_chat,
            started_at: Instant::now(),
            started_at_ms: crate::ui::time::now_ms(),
            status_text: None,
            caption_prev: None,
            caption_now: None,
            speaker_now: None,
            turns: 0,
            max_spoken_words: max_spoken_words.max(10),
            streaming_user_caption: false,
            awaiting_reply: false,
            saw_agent_running: false,
            baseline_loaded: baseline_reply_id.is_some(),
            last_user_text: None,
            baseline_reply_id,
            last_spoken_reply_id: None,
        });
        cx.notify();
    }

    pub fn set_session(
        &mut self,
        session_id: String,
        resolved_agent_id: Option<String>,
        max_spoken_words: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        if let Some(call) = &mut self.active {
            call.session_id = session_id;
            if call.agent_id.is_none() {
                call.agent_id = resolved_agent_id;
            }
            if let Some(words) = max_spoken_words.filter(|w| *w >= 10) {
                call.max_spoken_words = words;
            }
            cx.notify();
        }
    }

    pub fn set_agent_id(&mut self, agent_id: String, baseline_reply_id: Option<String>) {
        if let Some(call) = &mut self.active {
            call.agent_id = Some(agent_id);
            if call.baseline_reply_id.is_none() && !call.awaiting_reply {
                call.baseline_reply_id = baseline_reply_id;
            }
        }
    }

    pub fn set_baseline_reply_id(&mut self, reply_id: Option<String>, loaded: bool) {
        if let Some(call) = &mut self.active {
            if !call.awaiting_reply {
                call.baseline_reply_id = reply_id;
                call.baseline_loaded = loaded;
            }
        }
    }

    /// Reconciles live call state pushed from Core `DeviceView.voice_call` (e.g. Mute or End
    /// triggered from the Mac Notch wings).
    pub fn sync_from_core(&mut self, snapshot: Option<&VoiceCallSnapshot>, cx: &mut Context<Self>) {
        match (self.active.as_mut(), snapshot) {
            (Some(call), Some(remote)) if call.session_id == remote.session_id => {
                let mut changed = false;
                if call.muted != remote.muted {
                    call.muted = remote.muted;
                    if call.muted {
                        self.player.stop();
                    }
                    changed = true;
                }
                if call.phase != remote.phase {
                    call.phase = remote.phase;
                    if call.phase != VoiceCallPhase::Speaking {
                        self.player.stop();
                    }
                    changed = true;
                }
                if call.status_text != remote.status_text {
                    call.status_text = remote.status_text.clone();
                    changed = true;
                }
                if call.caption_prev != remote.caption_prev {
                    call.caption_prev = remote.caption_prev.clone();
                    changed = true;
                }
                if call.caption_now != remote.caption_now {
                    call.caption_now = remote.caption_now.clone();
                    changed = true;
                }
                if call.speaker_now != remote.speaker_now {
                    call.speaker_now = remote.speaker_now.clone();
                    changed = true;
                }
                if changed {
                    cx.notify();
                }
            }
            (Some(call), None) if !call.session_id.starts_with("pending-") => {
                // Ended from Notch or another client.
                self.player.stop();
                if let Some(ended) = self.active.take() {
                    cx.emit(CallEvent::Ended {
                        agent_id: ended.agent_id,
                        agent_name: ended.agent_name,
                        duration_ms: ended.started_at.elapsed().as_millis() as u64,
                        turns: ended.turns,
                        save_to_chat: ended.save_to_chat,
                    });
                }
                cx.notify();
            }
            (None, Some(remote)) => {
                let elapsed = crate::ui::time::now_ms().saturating_sub(remote.started_at);
                let started_at = Instant::now()
                    .checked_sub(Duration::from_millis(elapsed))
                    .unwrap_or_else(Instant::now);
                self.active = Some(ActiveCall {
                    session_id: remote.session_id.clone(),
                    agent_id: remote.agent_id.clone(),
                    agent_name: normalize_handle(&remote.agent_name),
                    project: None,
                    phase: remote.phase,
                    muted: remote.muted,
                    captions_on: true,
                    minimized: false,
                    save_to_chat: true,
                    started_at,
                    started_at_ms: remote.started_at,
                    status_text: remote.status_text.clone(),
                    caption_prev: remote.caption_prev.clone(),
                    caption_now: remote.caption_now.clone(),
                    speaker_now: remote.speaker_now.clone(),
                    turns: 0,
                    max_spoken_words: DEFAULT_MAX_SPOKEN_WORDS,
                    streaming_user_caption: false,
                    awaiting_reply: false,
                    saw_agent_running: false,
                    baseline_loaded: false,
                    last_user_text: None,
                    baseline_reply_id: None,
                    last_spoken_reply_id: None,
                });
                cx.notify();
            }
            _ => {}
        }
    }

    pub fn toggle_mute(&mut self, cx: &mut Context<Self>) -> Option<VoiceDuetUpdateParams> {
        let call = self.active.as_mut()?;
        call.muted = !call.muted;
        if call.muted {
            self.player.stop();
            call.streaming_user_caption = false;
            call.phase = VoiceCallPhase::Muted;
        } else {
            call.phase = VoiceCallPhase::Listening;
        }
        let params = VoiceDuetUpdateParams {
            session_id: call.session_id.clone(),
            phase: Some(call.phase),
            muted: Some(call.muted),
            ..Default::default()
        };
        cx.notify();
        Some(params)
    }

    pub fn toggle_captions(&mut self, cx: &mut Context<Self>) {
        if let Some(call) = self.active.as_mut() {
            call.captions_on = !call.captions_on;
            cx.notify();
        }
    }

    pub fn set_minimized(&mut self, minimized: bool, cx: &mut Context<Self>) {
        if let Some(call) = self.active.as_mut() {
            if call.minimized != minimized {
                call.minimized = minimized;
                cx.notify();
            }
        }
    }

    /// Triggers barge-in when the agent is speaking, or lets the user cycle/resume listening.
    pub fn barge_in(&mut self, cx: &mut Context<Self>) -> Option<VoiceDuetUpdateParams> {
        let call = self.active.as_mut()?;
        self.player.stop();
        if call.muted {
            call.muted = false;
            call.phase = VoiceCallPhase::Listening;
        } else if call.phase == VoiceCallPhase::Speaking {
            call.phase = VoiceCallPhase::BargeIn;
            call.status_text = None;
        } else {
            call.phase = VoiceCallPhase::Listening;
            call.status_text = None;
        }
        let params = VoiceDuetUpdateParams {
            session_id: call.session_id.clone(),
            phase: Some(call.phase),
            muted: Some(call.muted),
            status_text: Some(String::new()),
            ..Default::default()
        };
        cx.notify();
        Some(params)
    }

    /// Updates live captions in place as the user speaks before the turn commits.
    pub fn record_live_partial(
        &mut self,
        text: String,
        cx: &mut Context<Self>,
    ) -> Option<VoiceDuetUpdateParams> {
        let call = self.active.as_mut()?;
        if call.muted
            || !matches!(
                call.phase,
                VoiceCallPhase::Listening | VoiceCallPhase::BargeIn
            )
        {
            return None;
        }
        if call.caption_now.as_deref() == Some(text.as_str())
            && call.speaker_now.as_deref() == Some("You")
        {
            return None;
        }
        if !call.streaming_user_caption {
            call.caption_prev = call.caption_now.take();
            call.streaming_user_caption = true;
        }
        call.phase = VoiceCallPhase::Listening;
        call.caption_now = Some(text.clone());
        call.speaker_now = Some("You".to_owned());
        call.status_text = None;
        let params = VoiceDuetUpdateParams {
            session_id: call.session_id.clone(),
            caption_prev: call.caption_prev.clone(),
            caption_now: Some(text),
            speaker_now: Some("You".to_owned()),
            ..Default::default()
        };
        cx.notify();
        Some(params)
    }

    /// Records a spoken user turn into the live captions and moves the call to Thinking.
    pub fn record_user_turn(
        &mut self,
        text: String,
        baseline_reply_id: Option<String>,
        baseline_loaded: bool,
        cx: &mut Context<Self>,
    ) -> Option<VoiceDuetUpdateParams> {
        let call = self.active.as_mut()?;
        self.player.stop();
        call.turns = call.turns.saturating_add(1);
        if !call.streaming_user_caption {
            call.caption_prev = call.caption_now.take();
        }
        call.streaming_user_caption = false;
        call.awaiting_reply = true;
        call.saw_agent_running = false;
        call.baseline_loaded = baseline_loaded;
        call.last_user_text = Some(text.clone());
        call.baseline_reply_id = baseline_reply_id;
        call.caption_now = Some(text.clone());
        call.speaker_now = Some("You".to_owned());
        call.phase = VoiceCallPhase::Thinking;
        let status = format!("{} thinking…", call.agent_name);
        call.status_text = Some(status.clone());
        let params = VoiceDuetUpdateParams {
            session_id: call.session_id.clone(),
            phase: Some(call.phase),
            status_text: Some(status),
            caption_prev: call.caption_prev.clone(),
            caption_now: Some(text),
            speaker_now: Some("You".to_owned()),
            ..Default::default()
        };
        cx.notify();
        Some(params)
    }

    /// Moves the call back to Listening (e.g. after TTS ends, an empty turn, or a send error).
    pub fn return_to_listening(&mut self, cx: &mut Context<Self>) -> Option<VoiceDuetUpdateParams> {
        let call = self.active.as_mut()?;
        if call.muted {
            return None;
        }
        call.streaming_user_caption = false;
        call.awaiting_reply = false;
        call.saw_agent_running = false;
        call.phase = VoiceCallPhase::Listening;
        call.status_text = None;
        let params = VoiceDuetUpdateParams {
            session_id: call.session_id.clone(),
            phase: Some(call.phase),
            status_text: Some(String::new()),
            ..Default::default()
        };
        cx.notify();
        Some(params)
    }

    /// Updates live call captions and phase from agent activity (running / replied).
    /// Returns `(duet_update, spoken_reply_to_play, should_resume_listening)`.
    pub fn record_agent_state(
        &mut self,
        agent_id: &str,
        running: bool,
        step_text: Option<String>,
        latest_user_text: Option<String>,
        reply: Option<(String, String)>,
        cx: &mut Context<Self>,
    ) -> (Option<VoiceDuetUpdateParams>, Option<String>, bool) {
        let Some(call) = self.active.as_mut() else {
            return (None, None, false);
        };
        if call.agent_id.as_deref() != Some(agent_id) || call.muted {
            return (None, None, false);
        }
        if running {
            call.saw_agent_running = true;
            call.baseline_loaded = true;
            if call.phase != VoiceCallPhase::Thinking && !call.awaiting_reply {
                return (None, None, false);
            }
            let status = step_text
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("{} working…", call.agent_name));
            if call.phase == VoiceCallPhase::Thinking
                && call.status_text.as_deref() == Some(&status)
            {
                return (None, None, false);
            }
            call.phase = VoiceCallPhase::Thinking;
            call.status_text = Some(status.clone());
            cx.notify();
            return (
                Some(VoiceDuetUpdateParams {
                    session_id: call.session_id.clone(),
                    phase: Some(call.phase),
                    status_text: Some(status),
                    ..Default::default()
                }),
                None,
                false,
            );
        }

        if !(call.awaiting_reply || call.saw_agent_running) {
            call.baseline_loaded = true;
            if let Some((reply_id, _)) = reply {
                call.baseline_reply_id = Some(reply_id);
            }
            return (None, None, false);
        }

        // If the chat hadn't received its initial history snapshot before this turn was sent,
        // treat the first idle snapshot whose latest user message isn't our turn as pre-call
        // baseline history rather than speaking an old reply.
        if !call.baseline_loaded && !call.saw_agent_running {
            call.baseline_loaded = true;
            let matches_sent_turn = call
                .last_user_text
                .as_deref()
                .is_some_and(|sent| latest_user_text.as_deref() == Some(sent));
            if !matches_sent_turn {
                if let Some((reply_id, _)) = reply {
                    call.baseline_reply_id = Some(reply_id);
                }
                return (None, None, false);
            }
        }

        if let Some((reply_id, raw_reply)) = reply {
            let is_baseline = call.baseline_reply_id.as_deref() == Some(reply_id.as_str());
            let already_spoken = call.last_spoken_reply_id.as_deref() == Some(reply_id.as_str());
            if !is_baseline && !already_spoken {
                let spoken = format_spoken_reply(&raw_reply, call.max_spoken_words);
                call.awaiting_reply = false;
                call.saw_agent_running = false;
                call.streaming_user_caption = false;
                call.last_spoken_reply_id = Some(reply_id);
                if spoken.is_empty() {
                    let params = self.return_to_listening(cx);
                    return (params, None, true);
                }
                call.caption_prev = call.caption_now.take();
                call.caption_now = Some(spoken.clone());
                call.speaker_now = Some(call.agent_name.clone());
                call.phase = VoiceCallPhase::Speaking;
                call.status_text = None;
                let params = VoiceDuetUpdateParams {
                    session_id: call.session_id.clone(),
                    phase: Some(call.phase),
                    status_text: Some(String::new()),
                    caption_prev: call.caption_prev.clone(),
                    caption_now: Some(spoken.clone()),
                    speaker_now: Some(call.agent_name.clone()),
                    ..Default::default()
                };
                cx.notify();
                return (Some(params), Some(spoken), false);
            }
        }

        // Turn finished running with no speakable assistant text; return to Listening instead of
        // sticking on Thinking forever.
        if call.saw_agent_running {
            let params = self.return_to_listening(cx);
            return (params, None, true);
        }

        (None, None, false)
    }

    pub fn speak_reply(
        &mut self,
        text: String,
        tone: VoiceTone,
        cx: &mut Context<Self>,
        on_done: impl FnOnce(Option<VoiceDuetUpdateParams>, &mut AsyncApp) + 'static,
    ) {
        self.player.speak(text, tone, cx, on_done);
    }

    pub fn end(&mut self, cx: &mut Context<Self>) -> Option<(String, ActiveCall)> {
        self.player.stop();
        let ended = self.active.take()?;
        let session_id = ended.session_id.clone();
        cx.emit(CallEvent::Ended {
            agent_id: ended.agent_id.clone(),
            agent_name: ended.agent_name.clone(),
            duration_ms: ended.started_at.elapsed().as_millis() as u64,
            turns: ended.turns,
            save_to_chat: ended.save_to_chat,
        });
        cx.notify();
        Some((session_id, ended))
    }

    pub fn end_silently(&mut self, cx: &mut Context<Self>) -> Option<String> {
        self.player.stop();
        let ended = self.active.take()?;
        cx.notify();
        Some(ended.session_id)
    }
}

/// What a film has a live call show.
#[cfg(feature = "drive")]
pub enum Staged {
    Phase(VoiceCallPhase),
    Says {
        who: String,
        now: String,
        before: Option<String>,
    },
    Minimized(bool),
    End,
}

#[cfg(feature = "drive")]
impl LiveCall {
    /// Shows a call with `agent` as a film stages it, 42 seconds in, without the Core.
    pub fn stage(
        &mut self,
        agent: String,
        name: String,
        staged: Staged,
        status: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.active.is_none() {
            self.start_local(
                "pending-film".into(),
                Some(agent),
                name,
                None,
                true,
                true,
                None,
                DEFAULT_MAX_SPOKEN_WORDS,
                cx,
            );
            if let Some(call) = &mut self.active {
                call.started_at = Instant::now()
                    .checked_sub(Duration::from_secs(42))
                    .unwrap_or_else(Instant::now);
            }
        }
        let Some(call) = &mut self.active else {
            return;
        };
        match staged {
            Staged::Phase(phase) => {
                call.phase = phase;
                call.muted = phase == VoiceCallPhase::Muted;
                call.status_text = status;
            }
            Staged::Says { who, now, before } => {
                call.speaker_now = Some(who);
                call.caption_now = Some(now);
                call.caption_prev = before;
            }
            Staged::Minimized(minimized) => call.minimized = minimized,
            Staged::End => self.active = None,
        }
        cx.notify();
    }
}

fn normalize_handle(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "@Chief".to_owned()
    } else if trimmed.starts_with('@') {
        trimmed.to_owned()
    } else {
        format!("@{trimmed}")
    }
}

/// How far across the card's orb is, in points.
const ORB_SIDE: f32 = 190.;

/// What a click on one of a call's controls does, through the window's workbench.
fn does(
    bench: &WeakEntity<Workbench>,
    act: fn(&mut Workbench, &mut Window, &mut Context<Workbench>),
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let bench = bench.clone();
    move |_, window, cx| {
        bench.update(cx, |bench, cx| act(bench, window, cx)).ok();
    }
}

/// The dot that says a call is on, grey while its mic is muted.
fn live_dot(call: &ActiveCall, t: &Tokens) -> impl IntoElement {
    let ink = if call.muted { t.text_tertiary } else { t.live };
    div().size(px(7.)).rounded_full().flex_none().bg(ink)
}

/// How long the call has run. Whoever draws it keeps `clock::second`.
fn elapsed(call: &ActiveCall, t: &Tokens) -> impl IntoElement {
    let run = format_elapsed_ms(call.started_at.elapsed().as_millis() as u64);
    div()
        .flex_none()
        .font(theme::mono())
        .text_size(theme::ui_text(TEXT_2XS_H))
        .text_color(t.text_tertiary)
        .child(run)
}

/// The floating Live Call card. It is a view of its own, so what changes in a call draws this
/// card again and never the transcript behind it.
pub struct LiveCallOverlay {
    bench: WeakEntity<Workbench>,
    call: Entity<LiveCall>,
    orb: Orb,
    /// When the person's words last came in, and the moment of them the orb has yet to swell for.
    spoke: Option<Instant>,
    heard: Option<Instant>,
    _subs: [Subscription; 2],
}

impl LiveCallOverlay {
    pub fn new(
        bench: WeakEntity<Workbench>,
        call: Entity<LiveCall>,
        voice: &Entity<Dictation>,
        cx: &mut Context<Self>,
    ) -> Self {
        let subs = [
            cx.observe(&call, |_, _, cx| cx.notify()),
            cx.observe(voice, |card, voice, cx| {
                let spoke = (card.call.read(cx).active())
                    .filter(|call| !call.minimized)
                    .and_then(|call| {
                        let voice = voice.read(cx);
                        voice.live_call_speech().or_else(|| {
                            call.agent_id
                                .as_deref()
                                .and_then(|agent| voice.speech_into(agent))
                        })
                    })
                    .and_then(Speech::last);
                if spoke.is_some() && spoke != card.spoke {
                    (card.spoke, card.heard) = (spoke, spoke);
                    cx.notify();
                }
            }),
        ];
        Self {
            bench,
            call,
            orb: Orb::default(),
            spoke: None,
            heard: None,
            _subs: subs,
        }
    }
}

impl Render for LiveCallOverlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let call = (self.call.read(cx).active())
            .filter(|call| !call.minimized)
            .cloned();
        let Some(call) = call else {
            self.orb.hide(window, cx);
            return div().into_any_element();
        };
        clock::second(window, cx);
        let t = Tokens::get(cx).clone();
        let bench = &self.bench;
        let orb = (self.orb).show(call.phase, self.heard.take(), ORB_SIDE, window, cx);

        let header = div()
            .w_full()
            .pl(SPACE_1H)
            .flex()
            .items_center()
            .gap(SPACE_2)
            .child(live_dot(&call, &t))
            .child(
                ui::text(
                    t!("Live with {agent}", agent = call.agent_name.clone()),
                    TEXT_SM,
                    FontWeight::SEMIBOLD,
                )
                .min_w_0()
                .text_color(t.text_primary)
                .truncate(),
            )
            .child(elapsed(&call, &t))
            .child(div().flex_1())
            .child(
                IconButton::new("live-call-captions", Icon::Captions, t!("Live captions"))
                    .glyph(14.)
                    .when(call.captions_on, |button| button.tint(t.accent))
                    .on_click(does(bench, |bench, _, cx| bench.toggle_live_captions(cx))),
            )
            .child(
                IconButton::new(
                    "live-call-minimize-top",
                    Icon::Minimize,
                    t!("Minimize to call bar"),
                )
                .glyph(14.)
                .on_click(does(bench, |bench, _, cx| {
                    bench.minimize_live_call(true, cx)
                })),
            );

        let state = if call.phase == VoiceCallPhase::Thinking {
            let doing = (call.status_text.clone())
                .unwrap_or_else(|| format!("{} thinking…", call.agent_name));
            div()
                .h(px(26.))
                .max_w_full()
                .pl(px(9.))
                .pr(SPACE_3)
                .rounded_full()
                .bg(t.surface_raised)
                .border(theme::border())
                .border_color(t.border_strong)
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(ui::state_mark::twinkle("live-call-working", t.accent, 0.9))
                .child(
                    ui::text(doing, TEXT_XS_H, FontWeight::MEDIUM)
                        .min_w_0()
                        .text_color(t.text_secondary)
                        .truncate(),
                )
        } else {
            div().h(px(26.)).flex().items_center().child(
                ui::text(call.phase.label(), TEXT_XS_H, FontWeight::MEDIUM)
                    .text_color(t.text_tertiary),
            )
        };

        div()
            .id("voice-live-call-card")
            .block_mouse_except_scroll()
            .w(px(300.))
            .pt(SPACE_2H)
            .px(SPACE_2H)
            .pb(px(14.))
            .rounded(theme::radius_4())
            .bg(crate::see_through::overlay(t.surface_overlay, &t))
            .backdrop_blur(px(18.))
            .border(theme::border())
            .border_color(t.border_strong)
            .shadow(t.shadow_float())
            .flex()
            .flex_col()
            .items_center()
            .child(header)
            .child(
                div()
                    .id("live-call-orb-tap")
                    .mt(px(2.))
                    .mb(px(-4.))
                    .tooltip(ui::tooltip(match call.phase {
                        VoiceCallPhase::Speaking => t!("Tap to interrupt"),
                        VoiceCallPhase::Muted => t!("Tap to unmute"),
                        _ => t!("Listening"),
                    }))
                    .clicks(does(bench, |bench, _, cx| bench.barge_in_live_call(cx)))
                    .child(orb),
            )
            .child(state)
            .child(captions(&call, &t))
            .child(
                div()
                    .mt(SPACE_2H)
                    .flex()
                    .gap(px(18.))
                    .child(round_control(
                        "live-call-mute",
                        if call.muted { Icon::MicOff } else { Icon::Mic },
                        if call.muted { t!("Unmute") } else { t!("Mute") },
                        call.muted.then_some(t.text_primary),
                        does(bench, |bench, _, cx| bench.toggle_live_call_mute(cx)),
                        &t,
                    ))
                    .child(round_control(
                        "live-call-minimize",
                        Icon::Minimize,
                        t!("Minimize"),
                        None,
                        does(bench, |bench, _, cx| bench.minimize_live_call(true, cx)),
                        &t,
                    ))
                    .child(round_control(
                        "live-call-end",
                        Icon::Close,
                        t!("End"),
                        Some(t.danger),
                        does(bench, |bench, window, cx| bench.end_live_call(window, cx)),
                        &t,
                    )),
            )
            .into_any_element()
    }
}

/// What was just said and the line before it, under the orb. The room for them stays while
/// captions are off, so the controls below never jump.
fn captions(call: &ActiveCall, t: &Tokens) -> impl IntoElement {
    let lines = div()
        .w_full()
        .min_h(px(40.))
        .pt(SPACE_1H)
        .px(SPACE_2H)
        .flex()
        .flex_col()
        .gap(SPACE_0)
        .text_center();
    if !call.captions_on {
        return lines;
    }
    let Some(now) = call.caption_now.clone() else {
        return lines.child(
            div()
                .text_size(theme::ui_text(TEXT_XS))
                .line_height(gpui_kit::relative(1.4))
                .text_color(t.text_tertiary)
                .child(t!(
                    "Speak naturally to {agent}. Tap the orb to interrupt anytime.",
                    agent = call.agent_name.clone()
                )),
        );
    };
    let who = call.speaker_now.clone().unwrap_or_default();
    let said = StyledText::new(format!("{who}  {now}")).with_highlights([(
        0..who.len(),
        HighlightStyle {
            color: Some(t.text_tertiary),
            font_weight: Some(FontWeight::MEDIUM),
            ..HighlightStyle::default()
        },
    )]);
    lines
        .children(call.caption_prev.clone().map(|before| {
            ui::text(before, TEXT_2XS_H, FontWeight::NORMAL)
                .w_full()
                .text_color(t.text_tertiary)
                .truncate()
        }))
        .child(
            div()
                .text_size(theme::ui_text(TEXT_SM))
                .line_height(gpui_kit::relative(1.4))
                .text_color(t.text_primary)
                .child(said),
        )
}

/// One of the card's round controls with its name under it: on `fill` with a dark glyph, or
/// on the raised surface.
fn round_control(
    id: &'static str,
    icon: Icon,
    name: impl Into<SharedString>,
    fill: Option<Hsla>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    t: &Tokens,
) -> impl IntoElement {
    let name = name.into();
    let hover = t.surface_hover;
    let round = div()
        .size(px(40.))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center();
    let round = match fill {
        Some(fill) => round
            .bg(fill)
            .text_color(t.surface_sunken)
            .group_hover(id, |round| round.opacity(0.88)),
        None => round
            .bg(t.surface_raised)
            .border(theme::border())
            .border_color(t.border_strong)
            .text_color(t.text_primary)
            .group_hover(id, move |round| round.bg(hover)),
    };
    BaseButton::new(id)
        .group(id)
        .accessibility_label(name.clone())
        .flex()
        .flex_col()
        .items_center()
        .gap(px(5.))
        .on_click(on_click)
        .child(round.child(ui::icon(icon, 17.)))
        .child(ui::text(name, TEXT_2XS, FontWeight::MEDIUM).text_color(t.text_tertiary))
}

/// The bar a minimized call leaves across the top of the stage, whatever is on it, so the
/// person can keep reading chats, diffs and pages while on it.
pub struct MinimizedCallBar {
    bench: WeakEntity<Workbench>,
    call: Entity<LiveCall>,
    _sub: Subscription,
}

impl MinimizedCallBar {
    pub fn new(
        bench: WeakEntity<Workbench>,
        call: Entity<LiveCall>,
        cx: &mut Context<Self>,
    ) -> Self {
        let sub = cx.observe(&call, |_, _, cx| cx.notify());
        Self {
            bench,
            call,
            _sub: sub,
        }
    }
}

impl Render for MinimizedCallBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let call = (self.call.read(cx).active())
            .filter(|call| call.minimized)
            .cloned();
        let Some(call) = call else {
            orb::rest(orb::Moves::Bars, window, cx);
            return div().into_any_element();
        };
        clock::second(window, cx);
        let t = Tokens::get(cx).clone();
        let bench = &self.bench;
        let (hover, danger) = (t.surface_hover, t.danger);
        // An interruption is over by the time the bar is read, so it says the call listens.
        let state = match call.phase {
            VoiceCallPhase::BargeIn => VoiceCallPhase::Listening,
            phase => phase,
        };
        let bars = if call.muted {
            t.text_tertiary
        } else {
            t.accent
        };
        div()
            .id("voice-minimized-call-bar")
            .w_full()
            .flex_none()
            .h(px(36.))
            .pl(SPACE_4)
            .pr(SPACE_2)
            .bg(t.surface_composer)
            .border_b(theme::border())
            .border_color(t.border)
            .flex()
            .items_center()
            .gap(SPACE_2H)
            .child(live_dot(&call, &t))
            .child(orb::call_bars(bars, !call.muted, cx))
            .child(
                ui::text(
                    t!("Live with {agent}", agent = call.agent_name.clone()),
                    TEXT_XS_H,
                    FontWeight::MEDIUM,
                )
                .min_w_0()
                .text_color(t.text_primary)
                .truncate(),
            )
            .child(
                ui::text(state.label(), TEXT_XS_H, FontWeight::NORMAL)
                    .flex_none()
                    .text_color(t.text_tertiary),
            )
            .child(elapsed(&call, &t))
            .child(div().flex_1())
            .child(
                IconButton::new(
                    "minimized-call-mute",
                    if call.muted { Icon::MicOff } else { Icon::Mic },
                    if call.muted { t!("Unmute") } else { t!("Mute") },
                )
                .glyph(14.)
                .pressed(call.muted)
                .on_click(does(bench, |bench, _, cx| bench.toggle_live_call_mute(cx))),
            )
            .child(
                BaseButton::new("minimized-call-open")
                    .h(px(26.))
                    .px(px(9.))
                    .rounded(theme::radius_2())
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(5.))
                    .text_color(t.text_secondary)
                    .hover(move |open| open.bg(hover))
                    .on_click(does(bench, |bench, _, cx| {
                        bench.minimize_live_call(false, cx)
                    }))
                    .child(ui::icon(Icon::Maximize, 13.))
                    .child(ui::text(t!("Open"), TEXT_XS_H, FontWeight::MEDIUM)),
            )
            .child(
                BaseButton::new("minimized-call-end")
                    .h(px(26.))
                    .px(SPACE_2H)
                    .rounded(theme::radius_2())
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(5.))
                    .bg(danger)
                    .text_color(t.surface_sunken)
                    .hover(move |end| end.bg(danger.opacity(0.88)))
                    .on_click(does(bench, |bench, window, cx| {
                        bench.end_live_call(window, cx)
                    }))
                    .child(ui::icon(Icon::Close, 13.))
                    .child(ui::text(t!("End"), TEXT_XS_H, FontWeight::SEMIBOLD)),
            )
            .into_any_element()
    }
}

/// Compact `Live` badge rendered on an agent's rail row when a live call targets that agent.
pub fn rail_live_badge(cx: &App) -> AnyElement {
    let t = Tokens::get(cx).clone();
    div()
        .ml(SPACE_1)
        .px(SPACE_1H)
        .h(px(18.))
        .rounded_full()
        .bg(Hsla {
            a: 0.16,
            ..t.accent
        })
        .border(crate::theme::border())
        .border_color(Hsla {
            a: 0.32,
            ..t.accent
        })
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .child(waveform_bars(&[4., 8., 5.], 1.5, 1.5, t.accent))
        .child(ui::text(t!("Live"), TEXT_2XS, FontWeight::SEMIBOLD).text_color(t.accent))
        .into_any_element()
}

/// The composer's Live Call button: `primary` in Send's place and on Send's fill while the
/// draft is empty, or a quiet one beside the mic while something is drafted. A call that is on
/// with the chat's agent turns it the live colour.
pub fn live_call_button(
    id: &'static str,
    primary: bool,
    active: bool,
    on_click: Act,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let label = if active {
        t!("Open live call · ⌥Space")
    } else {
        t!("Talk live · ⌥Space")
    };
    let button = BaseButton::new(id)
        .accessibility_label(label)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme::radius_2())
        .tooltip(ui::tooltip(label))
        .on_click(move |_, window, cx| on_click(window, cx));
    let (button, bars) = if primary {
        let button = button
            .ml(px(3.))
            .size(px(30.))
            .bg(if active { t.live } else { t.text_primary })
            .hover(|button| button.opacity(0.9));
        (button, t.surface_sunken)
    } else {
        let hover = t.surface_hover;
        let button = button
            .size(px(31.))
            .when(active, |button| button.bg(t.live.opacity(0.16)))
            .hover(move |button| button.bg(hover));
        (button, if active { t.live } else { t.text_secondary })
    };
    button
        .child(waveform_bars(&[6., 11., 14., 10., 6.], 1.8, 1.8, bars))
        .into_any_element()
}

impl Workbench {
    /// Returns true if an active live voice call targets `agent_id` (or `@Chief` if `is_chief`).
    pub fn is_agent_live_call(&self, agent_id: &str, is_chief: bool, cx: &App) -> bool {
        self.live_call.read(cx).matches_agent(agent_id, is_chief)
    }

    /// `⌥Space` and the composer's call button: starts a call with the active agent (or `@Chief`),
    /// and while one is on, shows its card or puts it away in the bar. Only End hangs up.
    pub fn toggle_live_call(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(active) = self.live_call.read(cx).active().cloned() {
            return self.minimize_live_call(!active.minimized, cx);
        }
        let target_agent = self.agent().map(|agent| {
            let handle = agent.handle().map(|h| format!("@{h}")).unwrap_or_else(|| {
                if agent.chief {
                    "@Chief".to_owned()
                } else {
                    agent.title.clone()
                }
            });
            (agent.id.clone(), handle, Some(agent.project.clone()))
        });
        let (agent_id, agent_name, project) = match target_agent {
            Some((id, name, project)) => (Some(id), name, project),
            None => (
                None,
                "@Chief".to_owned(),
                self.project()
                    .map(|p| p.path.to_string_lossy().into_owned()),
            ),
        };
        self.start_live_call(agent_id, agent_name, project, window, cx);
    }

    /// Starts a live voice call with `agent_id` / `agent_name` (or restores it if already open).
    pub fn start_live_call(
        &mut self,
        agent_id: Option<String>,
        agent_name: String,
        project: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(active) = self.live_call.read(cx).active() {
            if active.minimized {
                self.minimize_live_call(false, cx);
            }
            return;
        }
        let resolved_agent_id = agent_id.or_else(|| self.find_chief_agent_id(project.as_deref()));
        let baseline_reply_id = resolved_agent_id
            .as_deref()
            .and_then(|id| self.chats.open.get(id))
            .and_then(|chat| chat.latest_assistant_reply(cx))
            .map(|(reply_id, _)| reply_id);
        let pending_id = format!("pending-{}", crate::ui::time::now_ms());
        let captions_on = self
            .voice_config
            .as_ref()
            .is_none_or(|cfg| cfg.live_captions);
        let save_to_chat = self
            .voice_config
            .as_ref()
            .is_none_or(|cfg| cfg.save_calls_to_chat);
        let max_spoken_words = self
            .voice_config
            .as_ref()
            .map_or(DEFAULT_MAX_SPOKEN_WORDS, |cfg| cfg.duet_max_words as usize);
        self.live_call.update(cx, |call, cx| {
            call.start_local(
                pending_id,
                resolved_agent_id.clone(),
                agent_name.clone(),
                project.clone(),
                captions_on,
                save_to_chat,
                baseline_reply_id,
                max_spoken_words,
                cx,
            );
        });
        if let Some(id) = resolved_agent_id.as_deref() {
            self.ensure_live_call_chat_attached(id, cx);
        }
        if !self.begin_live_call_listening(Some(window), cx) {
            return;
        }
        let target = Target::here(&self.asks);
        let params = VoiceDuetStartParams {
            project,
            agent_id: resolved_agent_id,
            agent_name: Some(agent_name),
            ..Default::default()
        };
        let req = target.request_typed::<call::VoiceDuetStart>(Some(params));
        cx.spawn(async move |this, cx| match req.await {
            Ok(session) => {
                let _ = this.update(cx, |bench, cx| {
                    let resolved = session.chief_agent_id.clone();
                    let max_words = Some(session.max_spoken_words as usize);
                    bench.live_call.update(cx, |call, cx| {
                        call.set_session(session.session_id, resolved.clone(), max_words, cx);
                    });
                    if let Some(id) = resolved.as_deref() {
                        bench.ensure_live_call_chat_attached(id, cx);
                        let (baseline, loaded) =
                            bench.chats.open.get(id).map_or((None, false), |chat| {
                                (
                                    chat.latest_assistant_reply(cx)
                                        .map(|(reply_id, _)| reply_id),
                                    chat.has_snapshot(),
                                )
                            });
                        bench
                            .live_call
                            .update(cx, |call, _| call.set_baseline_reply_id(baseline, loaded));
                    }
                });
            }
            Err(error) => {
                let _ = this.update(cx, |bench, cx| {
                    bench.stop_live_call_capture(cx);
                    bench.live_call.update(cx, |call, cx| call.end_silently(cx));
                    bench.live_call.update(cx, |_, cx| {
                        cx.emit(CallEvent::Notice(
                            t!("Could not start live call: {error}", error = error).into(),
                        ));
                    });
                    bench.parts.redraw_set(
                        crate::workbench::PartSet::AGENTS | crate::workbench::PartSet::STAGE,
                        cx,
                    );
                });
            }
        })
        .detach();
        self.parts.redraw_set(
            crate::workbench::PartSet::AGENTS | crate::workbench::PartSet::STAGE,
            cx,
        );
    }

    fn find_chief_agent_id(&self, project: Option<&str>) -> Option<String> {
        let view = self.shown()?;
        if let Some(folder) = project {
            if let Some(agent) = view
                .inbox
                .agents
                .iter()
                .find(|agent| agent.chief && agent.project.as_deref() == Some(folder))
            {
                return Some(agent.agent_id.clone());
            }
        }
        view.inbox
            .agents
            .iter()
            .find(|agent| agent.chief)
            .map(|agent| agent.agent_id.clone())
    }

    /// Starts or resumes hands-free mic capture for the active Live Call. Returns `false` if a
    /// fatal error ended the call.
    fn begin_live_call_listening(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(active) = self.live_call.read(cx).active().cloned() else {
            return false;
        };
        if active.muted
            || !matches!(
                active.phase,
                VoiceCallPhase::Listening | VoiceCallPhase::BargeIn
            )
        {
            return true;
        }
        match self.voice.update(cx, |voice, cx| {
            voice.start_live_call(active.agent_id.clone(), cx)
        }) {
            LiveStart::Started => true,
            LiveStart::NeedsEnable => {
                crate::settings::set(self, PreferenceChange::VoiceDictation(true));
                self.voice.update(cx, |voice, cx| voice.follow(true, cx));
                let note: SharedString = t!(
                    "Turning on local voice capture. Live call will start listening once the speech model is ready."
                )
                .into();
                if let Some(window) = window {
                    window.push_notification(note, cx);
                } else {
                    self.live_call
                        .update(cx, |_, cx| cx.emit(CallEvent::Notice(note)));
                }
                true
            }
            LiveStart::Preparing(note) => {
                if let Some(window) = window {
                    window.push_notification(note, cx);
                } else {
                    self.live_call
                        .update(cx, |_, cx| cx.emit(CallEvent::Notice(note)));
                }
                true
            }
            LiveStart::Failed(reason) => {
                self.abort_live_call_with_error(reason, window, cx);
                false
            }
        }
    }

    fn stop_live_call_capture(&mut self, cx: &mut Context<Self>) {
        self.voice.update(cx, |voice, cx| voice.stop_live_call(cx));
    }

    fn abort_live_call_with_error(
        &mut self,
        reason: SharedString,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.stop_live_call_capture(cx);
        if let Some(session_id) = self.live_call.update(cx, |call, cx| call.end_silently(cx)) {
            if !session_id.starts_with("pending-") {
                Target::here(&self.asks).call_quietly::<call::VoiceDuetStop>(VoiceDuetStopParams {
                    session_id,
                    reason: Some("capture_error".to_owned()),
                });
            }
        }
        if let Some(window) = window {
            window.push_notification(reason, cx);
        } else {
            self.live_call
                .update(cx, |_, cx| cx.emit(CallEvent::Notice(reason)));
        }
        self.parts.redraw_set(
            crate::workbench::PartSet::AGENTS | crate::workbench::PartSet::STAGE,
            cx,
        );
    }

    pub(crate) fn on_live_call_partial(&mut self, text: String, cx: &mut Context<Self>) {
        if let Some(params) = self
            .live_call
            .update(cx, |call, cx| call.record_live_partial(text, cx))
        {
            if !params.session_id.starts_with("pending-") {
                Target::here(&self.asks).call_quietly::<call::VoiceDuetUpdate>(params);
            }
        }
    }

    pub(crate) fn on_live_call_turn(
        &mut self,
        agent_id: Option<String>,
        raw_text: String,
        core_session_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = self.live_call.read(cx).active().cloned() else {
            if let Some(session_id) = core_session_id {
                Target::here(&self.asks).call_quietly::<call::VoiceDictationStop>(
                    VoiceDictationStopParams {
                        session_id,
                        cancel: true,
                        polish: Some(false),
                        draft_context: None,
                        transcript_override: None,
                    },
                );
            }
            return;
        };
        if active.muted {
            if let Some(session_id) = core_session_id {
                Target::here(&self.asks).call_quietly::<call::VoiceDictationStop>(
                    VoiceDictationStopParams {
                        session_id,
                        cancel: true,
                        polish: Some(false),
                        draft_context: None,
                        transcript_override: None,
                    },
                );
            }
            return;
        }
        if raw_text.trim().is_empty() {
            if let Some(session_id) = core_session_id {
                Target::here(&self.asks).call_quietly::<call::VoiceDictationStop>(
                    VoiceDictationStopParams {
                        session_id,
                        cancel: true,
                        polish: Some(false),
                        draft_context: None,
                        transcript_override: None,
                    },
                );
            }
            if let Some(params) = self
                .live_call
                .update(cx, |call, cx| call.return_to_listening(cx))
            {
                if !params.session_id.starts_with("pending-") {
                    Target::here(&self.asks).call_quietly::<call::VoiceDuetUpdate>(params);
                }
            }
            self.begin_live_call_listening(Some(window), cx);
            return;
        }
        let target_agent = active.agent_id.or(agent_id);
        if let Some(session_id) = core_session_id {
            let req = Target::here(&self.asks).request_typed::<call::VoiceDictationStop>(
                VoiceDictationStopParams {
                    session_id,
                    cancel: false,
                    polish: None,
                    draft_context: None,
                    transcript_override: Some(raw_text.clone()),
                },
            );
            cx.spawn_in(window, async move |this, cx| {
                let final_text = match req.await {
                    Ok(result) if !result.polished_text.trim().is_empty() => result.polished_text,
                    _ => raw_text,
                };
                let _ = this.update_in(cx, |bench, window, cx| {
                    bench.commit_live_call_user_turn(target_agent, final_text, window, cx);
                });
            })
            .detach();
        } else {
            self.commit_live_call_user_turn(target_agent, raw_text, window, cx);
        }
    }

    fn commit_live_call_user_turn(
        &mut self,
        hinted_agent_id: Option<String>,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed = text.trim().to_owned();
        if trimmed.is_empty() {
            self.begin_live_call_listening(Some(window), cx);
            return;
        }
        let Some(active) = self.live_call.read(cx).active().cloned() else {
            return;
        };
        if active.muted {
            return;
        }
        let resolved = active
            .agent_id
            .clone()
            .or(hinted_agent_id)
            .or_else(|| self.find_chief_agent_id(active.project.as_deref()));

        let Some(agent_id) = resolved else {
            if let Some(project) = active.project.clone() {
                let Some((target, project)) =
                    self.work_target(crate::hosts::Place::This, &project, cx)
                else {
                    return;
                };
                let req = target.request_typed::<call::OpenChief>(OpenChiefParams { project });
                cx.spawn_in(window, async move |this, cx| match req.await {
                    Ok(opened) => {
                        let _ = this.update_in(cx, |bench, window, cx| {
                            bench.live_call.update(cx, |call, _| {
                                call.set_agent_id(opened.agent_id.clone(), None)
                            });
                            bench.commit_live_call_user_turn(
                                Some(opened.agent_id),
                                trimmed,
                                window,
                                cx,
                            );
                        });
                    }
                    Err(error) => {
                        let _ = this.update_in(cx, |bench, window, cx| {
                            window.push_notification(
                                t!("Could not connect to @Chief: {error}", error = error),
                                cx,
                            );
                            if let Some(params) = bench
                                .live_call
                                .update(cx, |call, cx| call.return_to_listening(cx))
                            {
                                if !params.session_id.starts_with("pending-") {
                                    Target::here(&bench.asks)
                                        .call_quietly::<call::VoiceDuetUpdate>(params);
                                }
                            }
                            bench.begin_live_call_listening(Some(window), cx);
                        });
                    }
                })
                .detach();
                return;
            }
            window.push_notification(t!("No active agent is connected for this live call."), cx);
            if let Some(params) = self
                .live_call
                .update(cx, |call, cx| call.return_to_listening(cx))
            {
                if !params.session_id.starts_with("pending-") {
                    Target::here(&self.asks).call_quietly::<call::VoiceDuetUpdate>(params);
                }
            }
            self.begin_live_call_listening(Some(window), cx);
            return;
        };

        self.ensure_live_call_chat_attached(&agent_id, cx);
        let (baseline_reply_id, baseline_loaded) =
            self.chats
                .open
                .get(&agent_id)
                .map_or((None, false), |chat| {
                    (
                        chat.latest_assistant_reply(cx)
                            .map(|(reply_id, _)| reply_id),
                        chat.has_snapshot(),
                    )
                });
        self.live_call.update(cx, |call, _| {
            call.set_agent_id(agent_id.clone(), baseline_reply_id.clone())
        });
        if let Some(params) = self.live_call.update(cx, |call, cx| {
            call.record_user_turn(trimmed.clone(), baseline_reply_id, baseline_loaded, cx)
        }) {
            if !params.session_id.starts_with("pending-") {
                Target::here(&self.asks).call_quietly::<call::VoiceDuetUpdate>(params);
            }
        }

        let steer = self
            .chats
            .open
            .get(&agent_id)
            .is_some_and(crate::chat::Chat::steers);
        let mut prompt = PromptChatParams::new(agent_id.clone(), trimmed);
        prompt.steer = steer;
        let req = self
            .chat_target(&agent_id)
            .request_typed::<call::PromptChat>(prompt);
        cx.spawn_in(window, async move |this, cx| {
            if let Err(error) = req.await {
                let _ = this.update_in(cx, |bench, window, cx| {
                    window.push_notification(
                        t!("Could not send voice message: {error}", error = error),
                        cx,
                    );
                    if let Some(params) = bench
                        .live_call
                        .update(cx, |call, cx| call.return_to_listening(cx))
                    {
                        if !params.session_id.starts_with("pending-") {
                            Target::here(&bench.asks).call_quietly::<call::VoiceDuetUpdate>(params);
                        }
                    }
                    bench.begin_live_call_listening(Some(window), cx);
                });
            }
        })
        .detach();
    }

    pub(crate) fn on_live_call_voice_ready(&mut self, cx: &mut Context<Self>) {
        self.begin_live_call_listening(None, cx);
    }

    pub(crate) fn on_live_call_voice_failed(
        &mut self,
        fatal: bool,
        message: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.live_call.read(cx).is_active() {
            window.push_notification(message, cx);
            return;
        }
        if fatal {
            self.abort_live_call_with_error(message, Some(window), cx);
        } else {
            window.push_notification(message, cx);
            self.begin_live_call_listening(Some(window), cx);
        }
    }

    /// Feeds agent turn status and finished assistant replies into the active Live Call, speaking
    /// new replies aloud and resuming mic capture once playback ends.
    pub(crate) fn sync_live_call_with_chat(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        let matches = self
            .live_call
            .read(cx)
            .active()
            .is_some_and(|call| call.agent_id.as_deref() == Some(agent_id) && !call.muted);
        if !matches {
            return;
        }
        let Some((running, step_text, latest_user, reply)) =
            self.chats.open.get(agent_id).map(|chat| {
                (
                    chat.running(),
                    chat.activity_step(),
                    chat.latest_user_text(cx),
                    chat.latest_assistant_reply(cx),
                )
            })
        else {
            return;
        };
        let (update, spoken, resume_listening) = self.live_call.update(cx, |call, cx| {
            call.record_agent_state(agent_id, running, step_text, latest_user, reply, cx)
        });
        if let Some(params) = update {
            if !params.session_id.starts_with("pending-") {
                Target::here(&self.asks).call_quietly::<call::VoiceDuetUpdate>(params);
            }
        }
        if let Some(spoken_text) = spoken {
            self.stop_live_call_capture(cx);
            let tone = self
                .voice_config
                .as_ref()
                .map_or(VoiceTone::Calm, |cfg| cfg.speaking_voice);
            let bench_weak = cx.weak_entity();
            self.live_call.update(cx, |call, cx| {
                call.speak_reply(spoken_text, tone, cx, move |params, cx| {
                    let _ = bench_weak.update(cx, |bench, cx| {
                        if let Some(params) = params {
                            if !params.session_id.starts_with("pending-") {
                                Target::here(&bench.asks)
                                    .call_quietly::<call::VoiceDuetUpdate>(params);
                            }
                        }
                        bench.begin_live_call_listening(None, cx);
                    });
                });
            });
        } else if resume_listening {
            self.begin_live_call_listening(None, cx);
        }
    }

    pub fn toggle_live_call_mute(&mut self, cx: &mut Context<Self>) {
        if let Some(params) = self.live_call.update(cx, |call, cx| call.toggle_mute(cx)) {
            let muted = params.muted.unwrap_or(false);
            if !params.session_id.starts_with("pending-") {
                Target::here(&self.asks).call_quietly::<call::VoiceDuetUpdate>(params);
            }
            if muted {
                self.stop_live_call_capture(cx);
            } else {
                self.begin_live_call_listening(None, cx);
            }
        }
    }

    pub fn toggle_live_captions(&mut self, cx: &mut Context<Self>) {
        self.live_call
            .update(cx, |call, cx| call.toggle_captions(cx));
    }

    pub fn minimize_live_call(&mut self, minimized: bool, cx: &mut Context<Self>) {
        self.live_call
            .update(cx, |call, cx| call.set_minimized(minimized, cx));
        self.parts.redraw_set(crate::workbench::PartSet::STAGE, cx);
    }

    pub fn barge_in_live_call(&mut self, cx: &mut Context<Self>) {
        let was_listening = self.live_call.read(cx).active().is_some_and(|call| {
            !call.muted
                && matches!(
                    call.phase,
                    VoiceCallPhase::Listening | VoiceCallPhase::BargeIn
                )
        });
        if was_listening
            && self
                .voice
                .update(cx, |voice, cx| voice.commit_live_turn(cx))
        {
            return;
        }
        if let Some(params) = self.live_call.update(cx, |call, cx| call.barge_in(cx)) {
            if !params.session_id.starts_with("pending-") {
                Target::here(&self.asks).call_quietly::<call::VoiceDuetUpdate>(params);
            }
            self.begin_live_call_listening(None, cx);
        }
    }

    pub fn end_live_call(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_live_call_capture(cx);
        if let Some((session_id, _)) = self.live_call.update(cx, |call, cx| call.end(cx)) {
            if !session_id.starts_with("pending-") {
                Target::here(&self.asks).call_quietly::<call::VoiceDuetStop>(VoiceDuetStopParams {
                    session_id,
                    reason: Some("ended_by_user".to_owned()),
                });
            }
            self.parts.redraw_set(
                crate::workbench::PartSet::AGENTS | crate::workbench::PartSet::STAGE,
                cx,
            );
            let _ = window;
        }
    }

    pub fn on_live_call_event(
        &mut self,
        event: &CallEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            CallEvent::Ended {
                agent_name,
                duration_ms,
                turns,
                save_to_chat,
                ..
            } => {
                let elapsed = format_elapsed_ms(*duration_ms);
                let note: SharedString = if *save_to_chat && *turns > 0 {
                    t!(
                        "Call with {agent} ended ({elapsed}). Saved to chat.",
                        agent = agent_name,
                        elapsed = elapsed
                    )
                    .into()
                } else {
                    t!(
                        "Call with {agent} ended ({elapsed}).",
                        agent = agent_name,
                        elapsed = elapsed
                    )
                    .into()
                };
                window.push_notification(note, cx);
                self.parts.redraw_set(
                    crate::workbench::PartSet::AGENTS | crate::workbench::PartSet::STAGE,
                    cx,
                );
            }
            CallEvent::Notice(msg) => window.push_notification(msg.clone(), cx),
        }
    }

    /// Syncs inbound `DeviceView.voice_call` updates from Core (including actions triggered on
    /// the Mac Notch wings).
    pub fn sync_voice_call_from_view(
        &mut self,
        snapshot: Option<&VoiceCallSnapshot>,
        cx: &mut Context<Self>,
    ) {
        let prev = self
            .live_call
            .read(cx)
            .active()
            .map(|call| (call.muted, call.phase));
        self.live_call
            .update(cx, |call, cx| call.sync_from_core(snapshot, cx));
        let next = self
            .live_call
            .read(cx)
            .active()
            .map(|call| (call.muted, call.phase));
        if prev.is_none() {
            if let Some(id) = self
                .live_call
                .read(cx)
                .active()
                .and_then(|call| call.agent_id.clone())
            {
                self.ensure_live_call_chat_attached(&id, cx);
            }
        }
        let was_capturing = matches!(
            prev,
            Some((false, VoiceCallPhase::Listening | VoiceCallPhase::BargeIn))
        );
        let should_capture = matches!(
            next,
            Some((false, VoiceCallPhase::Listening | VoiceCallPhase::BargeIn))
        );
        if next.is_none() || (was_capturing && !should_capture) {
            self.stop_live_call_capture(cx);
        } else if !was_capturing && should_capture {
            self.begin_live_call_listening(None, cx);
        }
        if prev.is_some() != next.is_some() {
            self.parts.redraw_set(
                crate::workbench::PartSet::AGENTS | crate::workbench::PartSet::STAGE,
                cx,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use gpui_kit::AppContext;

    use super::*;

    #[gpui::test]
    fn live_call_turn_lifecycle_speaks_only_new_replies_and_deduplicates(cx: &mut TestAppContext) {
        let call = cx.new(|_| LiveCall::default());

        call.update(cx, |call, cx| {
            call.start_local(
                "vduet-1".into(),
                Some("chief-1".into()),
                "Chief".into(),
                Some("/tmp/repo".into()),
                true,
                true,
                Some("old-msg:p1:9".into()),
                90,
                cx,
            );

            // Streaming partials update caption_now in place without duplicating caption_prev.
            assert!(call.record_live_partial("hello".into(), cx).is_some());
            assert!(call.record_live_partial("hello chief".into(), cx).is_some());
            let active = call.active().expect("active");
            assert_eq!(active.caption_prev, None);
            assert_eq!(active.caption_now.as_deref(), Some("hello chief"));
            assert_eq!(active.speaker_now.as_deref(), Some("You"));

            // Committing the turn moves to Thinking and preserves clean caption_prev.
            let update = call
                .record_user_turn("hello chief".into(), Some("old-msg:p1:9".into()), true, cx)
                .expect("user turn update");
            assert_eq!(update.phase, Some(VoiceCallPhase::Thinking));
            assert_eq!(call.active().unwrap().turns, 1);

            // Baseline reply from before the turn must never be spoken.
            let (upd, spoken, resume) = call.record_agent_state(
                "chief-1",
                false,
                None,
                Some("older prompt".into()),
                Some(("old-msg:p1:9".into(), "Old reply".into())),
                cx,
            );
            assert!(upd.is_none());
            assert!(spoken.is_none());
            assert!(!resume);

            // Agent running updates the Thinking status.
            let (upd, spoken, resume) = call.record_agent_state(
                "chief-1",
                true,
                Some("Checking CI…".into()),
                Some("hello chief".into()),
                None,
                cx,
            );
            assert_eq!(
                upd.as_ref().and_then(|u| u.status_text.as_deref()),
                Some("Checking CI…")
            );
            assert!(spoken.is_none());
            assert!(!resume);

            // New assistant reply transitions to Speaking with markdown stripped.
            let (upd, spoken, resume) = call.record_agent_state(
                "chief-1",
                false,
                None,
                Some("hello chief".into()),
                Some((
                    "new-msg:p1:39".into(),
                    "All **checks** passed — ready to ship?".into(),
                )),
                cx,
            );
            assert_eq!(upd.unwrap().phase, Some(VoiceCallPhase::Speaking));
            assert_eq!(spoken.as_deref(), Some("All checks passed, ready to ship?"));
            assert!(!resume);
            let active = call.active().expect("active");
            assert_eq!(active.caption_prev.as_deref(), Some("hello chief"));
            assert_eq!(active.speaker_now.as_deref(), Some("@Chief"));

            // Repeating the same finished snapshot must not re-speak.
            let (upd, spoken, resume) = call.record_agent_state(
                "chief-1",
                false,
                None,
                Some("hello chief".into()),
                Some((
                    "new-msg:p1:39".into(),
                    "All **checks** passed — ready to ship?".into(),
                )),
                cx,
            );
            assert!(upd.is_none());
            assert!(spoken.is_none());
            assert!(!resume);
        });
    }

    #[gpui::test]
    fn late_loaded_chat_baseline_and_empty_turn_return_to_listening(cx: &mut TestAppContext) {
        let call = cx.new(|_| LiveCall::default());

        call.update(cx, |call, cx| {
            call.start_local(
                "vduet-2".into(),
                Some("chief-1".into()),
                "@Chief".into(),
                None,
                true,
                true,
                None,
                90,
                cx,
            );

            // Chat had not loaded its snapshot yet when the user turn was sent.
            call.record_user_turn("what is the status?".into(), None, false, cx);

            // First idle snapshot contains pre-call history; must be recorded as baseline, not spoken.
            let (upd, spoken, resume) = call.record_agent_state(
                "chief-1",
                false,
                None,
                Some("old prompt from yesterday".into()),
                Some(("old-9:p1:18".into(), "Yesterday's answer".into())),
                cx,
            );
            assert!(upd.is_none());
            assert!(spoken.is_none());
            assert!(!resume);

            // Agent runs and finishes without producing any new speakable text.
            call.record_agent_state(
                "chief-1",
                true,
                None,
                Some("what is the status?".into()),
                None,
                cx,
            );
            let (upd, spoken, resume) = call.record_agent_state(
                "chief-1",
                false,
                None,
                Some("what is the status?".into()),
                None,
                cx,
            );
            assert_eq!(upd.unwrap().phase, Some(VoiceCallPhase::Listening));
            assert!(spoken.is_none());
            assert!(resume);
        });
    }

    #[gpui::test]
    fn speech_completion_releases_live_call_borrow_before_on_done(cx: &mut TestAppContext) {
        use std::cell::Cell;

        let call = cx.new(|_| LiveCall::default());
        let call_handle = call.clone();
        let finished = Rc::new(Cell::new(false));
        let finished_cb = Rc::clone(&finished);

        call.update(cx, |live, cx| {
            live.start_local(
                "vduet-3".into(),
                Some("chief-1".into()),
                "@Chief".into(),
                None,
                true,
                true,
                None,
                90,
                cx,
            );
            live.record_user_turn("status?".into(), None, true, cx);
            let (_, spoken, _) = live.record_agent_state(
                "chief-1",
                false,
                None,
                Some("status?".into()),
                Some(("reply-1".into(), "All good.".into())),
                cx,
            );
            assert_eq!(spoken.as_deref(), Some("All good."));
            assert_eq!(live.active().unwrap().phase, VoiceCallPhase::Speaking);

            live.player.speak_with(
                |_, _, _| {},
                cx,
                move |params, cx| {
                    assert_eq!(
                        params.as_ref().and_then(|p| p.phase),
                        Some(VoiceCallPhase::Listening)
                    );
                    // Reading and updating LiveCall here panicked with re-entrant borrow in SIKEMUX-DESKTOP-1C.
                    let phase = call_handle.read_with(cx, |live, _| live.active().map(|c| c.phase));
                    assert_eq!(phase, Some(VoiceCallPhase::Listening));
                    call_handle.update(cx, |_, cx| {
                        cx.emit(CallEvent::Notice("resumed".into()));
                    });
                    finished_cb.set(true);
                },
            );
        });

        cx.run_until_parked();
        assert!(finished.get());
        assert_eq!(
            call.read_with(cx, |live, _| live.active().map(|c| c.phase)),
            Some(VoiceCallPhase::Listening)
        );
    }

    #[gpui::test]
    fn speech_stopped_before_completion_skips_on_done(cx: &mut TestAppContext) {
        use std::cell::Cell;

        let call = cx.new(|_| LiveCall::default());
        let called = Rc::new(Cell::new(false));
        let called_cb = Rc::clone(&called);

        call.update(cx, |live, cx| {
            live.start_local(
                "vduet-4".into(),
                Some("chief-1".into()),
                "@Chief".into(),
                None,
                true,
                true,
                None,
                90,
                cx,
            );
            live.record_user_turn("status?".into(), None, true, cx);
            live.record_agent_state(
                "chief-1",
                false,
                None,
                Some("status?".into()),
                Some(("reply-2".into(), "All good.".into())),
                cx,
            );
            live.player.speak_with(
                |_, _, _| {},
                cx,
                move |_, _| {
                    called_cb.set(true);
                },
            );
            live.barge_in(cx);
        });

        cx.run_until_parked();
        assert!(!called.get());
        assert_eq!(
            call.read_with(cx, |live, _| live.active().map(|c| c.phase)),
            Some(VoiceCallPhase::BargeIn)
        );
    }
}
