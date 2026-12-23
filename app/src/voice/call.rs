//! Live two-way Voice Call state, floating right-docked Live Call card, the call bar a
//! minimized call leaves under the chat's header, one-tap composer Live Call button, and agent
//! rail `Live` badge.

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::WindowExt;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, ClickEvent, Context, Entity, EventEmitter, FontWeight,
    HighlightStyle, Hsla, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, StyledText, Subscription, WeakEntity, Window,
};
use sikemux_calls::call;
use sikemux_calls::voice::{VoiceDuetStartParams, VoiceDuetStopParams, VoiceDuetUpdateParams};
use sikemux_view::voice::{VoiceCallPhase, VoiceCallSnapshot};

use crate::core::Target;
use crate::icons::Icon;
use crate::theme::{
    self, Tokens, SPACE_0, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, SPACE_4, TEXT_2XS,
    TEXT_2XS_H, TEXT_SM, TEXT_XS, TEXT_XS_H,
};
use crate::ui::{self, clock, Clicks, IconButton};
use crate::voice::orb::{self, format_elapsed_ms, waveform_bars, Orb, Speech};
use crate::voice::Dictation;
use crate::workbench::Workbench;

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
}

/// The live call, if one is on. What moves in it is drawn by `voice::orb` from the time alone,
/// so nothing here ticks.
#[derive(Default)]
pub struct LiveCall {
    active: Option<ActiveCall>,
}

impl EventEmitter<CallEvent> for LiveCall {}

impl LiveCall {
    pub fn active(&self) -> Option<&ActiveCall> {
        self.active.as_ref()
    }

    pub fn is_active(&self) -> bool {
        self.active.is_some()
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
        cx: &mut Context<Self>,
    ) {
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
        });
        cx.notify();
    }

    pub fn set_session_id(&mut self, session_id: String, cx: &mut Context<Self>) {
        if let Some(call) = &mut self.active {
            call.session_id = session_id;
            cx.notify();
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
                    changed = true;
                }
                if call.phase != remote.phase {
                    call.phase = remote.phase;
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
                });
                cx.notify();
            }
            _ => {}
        }
    }

    pub fn toggle_mute(&mut self, cx: &mut Context<Self>) -> Option<VoiceDuetUpdateParams> {
        let call = self.active.as_mut()?;
        call.muted = !call.muted;
        call.phase = if call.muted {
            VoiceCallPhase::Muted
        } else {
            VoiceCallPhase::Listening
        };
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

    /// Records a spoken user turn into the live captions and moves the call to Thinking.
    pub fn record_user_turn(
        &mut self,
        text: String,
        cx: &mut Context<Self>,
    ) -> Option<VoiceDuetUpdateParams> {
        let call = self.active.as_mut()?;
        call.turns = call.turns.saturating_add(1);
        call.caption_prev = call.caption_now.take();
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

    /// Updates live call captions and phase from agent activity (running / replied).
    pub fn record_agent_state(
        &mut self,
        agent_id: &str,
        running: bool,
        reply_excerpt: Option<String>,
        cx: &mut Context<Self>,
    ) -> Option<VoiceDuetUpdateParams> {
        let call = self.active.as_mut()?;
        if call.agent_id.as_deref() != Some(agent_id) {
            return None;
        }
        if call.muted {
            return None;
        }
        if running {
            if call.phase == VoiceCallPhase::Thinking {
                return None;
            }
            call.phase = VoiceCallPhase::Thinking;
            let status = format!("{} working…", call.agent_name);
            call.status_text = Some(status.clone());
            cx.notify();
            return Some(VoiceDuetUpdateParams {
                session_id: call.session_id.clone(),
                phase: Some(call.phase),
                status_text: Some(status),
                ..Default::default()
            });
        }
        if let Some(excerpt) = reply_excerpt {
            if call.caption_now.as_deref() != Some(excerpt.as_str()) {
                call.caption_prev = call.caption_now.take();
                call.caption_now = Some(excerpt.clone());
                call.speaker_now = Some(call.agent_name.clone());
                call.phase = VoiceCallPhase::Speaking;
                call.status_text = None;
                cx.notify();
                return Some(VoiceDuetUpdateParams {
                    session_id: call.session_id.clone(),
                    phase: Some(call.phase),
                    status_text: Some(String::new()),
                    caption_prev: call.caption_prev.clone(),
                    caption_now: Some(excerpt),
                    speaker_now: Some(call.agent_name.clone()),
                    ..Default::default()
                });
            }
        }
        None
    }

    pub fn end(&mut self, cx: &mut Context<Self>) -> Option<(String, ActiveCall)> {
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
                    .and_then(|call| call.agent_id.as_deref())
                    .and_then(|agent| voice.read(cx).speech_into(agent))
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

/// The bar a minimized call leaves under a chat's header, so the person can keep reading
/// chats, diffs and pages while on it.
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

    /// Toggles the live voice call via `⌥Space`: opens/starts a call with the active agent (or
    /// `@Chief`), or restores a minimized call, or toggles mute/focus if already open.
    pub fn toggle_live_call(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(active) = self.live_call.read(cx).active().cloned() {
            if active.minimized {
                self.minimize_live_call(false, cx);
            } else {
                self.end_live_call(window, cx);
            }
            return;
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
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(active) = self.live_call.read(cx).active() {
            if active.minimized {
                self.minimize_live_call(false, cx);
            }
            return;
        }
        let pending_id = format!("pending-{}", crate::ui::time::now_ms());
        let captions_on = self
            .voice_config
            .as_ref()
            .is_none_or(|cfg| cfg.live_captions);
        let save_to_chat = self
            .voice_config
            .as_ref()
            .is_none_or(|cfg| cfg.save_calls_to_chat);
        self.live_call.update(cx, |call, cx| {
            call.start_local(
                pending_id,
                agent_id.clone(),
                agent_name.clone(),
                project.clone(),
                captions_on,
                save_to_chat,
                cx,
            );
        });
        let target = Target::here(&self.asks);
        let params = VoiceDuetStartParams {
            project,
            agent_id,
            agent_name: Some(agent_name),
            ..Default::default()
        };
        let req = target.request_typed::<call::VoiceDuetStart>(Some(params));
        cx.spawn(async move |this, cx| {
            if let Ok(session) = req.await {
                let _ = this.update(cx, |bench, cx| {
                    bench
                        .live_call
                        .update(cx, |call, cx| call.set_session_id(session.session_id, cx));
                });
            }
        })
        .detach();
        self.parts.redraw_set(
            crate::workbench::PartSet::AGENTS | crate::workbench::PartSet::STAGE,
            cx,
        );
    }

    pub fn toggle_live_call_mute(&mut self, cx: &mut Context<Self>) {
        if let Some(params) = self.live_call.update(cx, |call, cx| call.toggle_mute(cx)) {
            if !params.session_id.starts_with("pending-") {
                Target::here(&self.asks).call_quietly::<call::VoiceDuetUpdate>(params);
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
        if let Some(params) = self.live_call.update(cx, |call, cx| call.barge_in(cx)) {
            if !params.session_id.starts_with("pending-") {
                Target::here(&self.asks).call_quietly::<call::VoiceDuetUpdate>(params);
            }
        }
    }

    pub fn end_live_call(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
                save_to_chat,
                ..
            } => {
                let elapsed = format_elapsed_ms(*duration_ms);
                let note: SharedString = if *save_to_chat && *duration_ms >= 2_000 {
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
        let was_active = self.live_call.read(cx).is_active();
        self.live_call
            .update(cx, |call, cx| call.sync_from_core(snapshot, cx));
        let now_active = self.live_call.read(cx).is_active();
        if was_active != now_active {
            self.parts.redraw_set(
                crate::workbench::PartSet::AGENTS | crate::workbench::PartSet::STAGE,
                cx,
            );
        }
    }
}
