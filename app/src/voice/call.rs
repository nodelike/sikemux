//! Live two-way Voice Call state, floating right-docked Live Call card, minimized call bar
//! above the composer, one-tap composer Live Call button, and agent rail `Live` badge.

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::WindowExt;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Context, Entity, EventEmitter, FontWeight, Hsla, InteractiveElement,
    IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled,
    Subscription, Task, WeakEntity, Window,
};
use sikemux_calls::call;
use sikemux_calls::voice::{VoiceDuetStartParams, VoiceDuetStopParams, VoiceDuetUpdateParams};
use sikemux_view::voice::{VoiceCallPhase, VoiceCallSnapshot};

use crate::core::Target;
use crate::icons::Icon;
use crate::theme::{
    self, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, TEXT_2XS, TEXT_2XS_H, TEXT_SM,
    TEXT_XS,
};
use crate::ui::{self, Clicks, IconButton};
use crate::voice::orb::{cymatics_orb, format_elapsed_ms, waveform_bars};
use crate::workbench::Workbench;

const ANIMATION_TICK: Duration = Duration::from_millis(120);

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

/// Entity managing the active live call and its animation clock (zero CPU when idle).
#[derive(Default)]
pub struct LiveCall {
    active: Option<ActiveCall>,
    phase_t: f32,
    _ticker: Option<Task<()>>,
}

impl EventEmitter<CallEvent> for LiveCall {}

impl LiveCall {
    pub fn active(&self) -> Option<&ActiveCall> {
        self.active.as_ref()
    }

    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub fn phase_t(&self) -> f32 {
        self.phase_t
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

    pub fn elapsed_ms(&self) -> u64 {
        self.active
            .as_ref()
            .map_or(0, |call| call.started_at.elapsed().as_millis() as u64)
    }

    fn ensure_ticker(&mut self, cx: &mut Context<Self>) {
        if self._ticker.is_some() {
            return;
        }
        self._ticker = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(ANIMATION_TICK).await;
            let keep_going = this
                .update(cx, |call, cx| {
                    if call.active.is_none() {
                        call._ticker = None;
                        return false;
                    }
                    call.phase_t = (call.phase_t + 0.12) % 10_000.0;
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !keep_going {
                break;
            }
        }));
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
        self.phase_t = 0.0;
        self.ensure_ticker(cx);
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
                let ended = self.active.take();
                self._ticker = None;
                if let Some(ended) = ended {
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
                self.ensure_ticker(cx);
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
        self._ticker = None;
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

/// Right-docked floating Live Call overlay view, observing `LiveCall` so orb animations redraw
/// only this card and never the chat transcript behind it.
pub struct LiveCallOverlay {
    bench: WeakEntity<Workbench>,
    call: Entity<LiveCall>,
    _sub: Subscription,
}

impl LiveCallOverlay {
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

impl Render for LiveCallOverlay {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let live = self.call.read(cx);
        let Some(active) = live.active() else {
            return div().into_any_element();
        };
        if active.minimized {
            return div().into_any_element();
        }
        let elapsed = format_elapsed_ms(live.elapsed_ms());
        let phase_t = live.phase_t();
        let active = active.clone();
        let t = Tokens::get(cx).clone();
        let bench = self.bench.clone();

        let dot_color = match active.phase {
            VoiceCallPhase::Muted => t.text_disabled,
            VoiceCallPhase::Thinking => t.warn,
            _ => t.live,
        };
        let phase_color = match active.phase {
            VoiceCallPhase::BargeIn => t.live,
            VoiceCallPhase::Thinking => t.warn,
            VoiceCallPhase::Muted => t.text_tertiary,
            _ => t.text_primary,
        };
        let ground = crate::see_through::overlay(t.surface_overlay, &t);

        div()
            .id("voice-live-call-card")
            .block_mouse_except_scroll()
            .w(px(300.))
            .rounded(theme::radius_3())
            .bg(ground)
            .backdrop_blur(px(22.))
            .border(crate::theme::border())
            .border_color(Hsla {
                a: 0.32,
                ..t.accent
            })
            .shadow(t.shadow_float())
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                // Top header bar.
                div()
                    .px(SPACE_3)
                    .py(SPACE_2H)
                    .border_b(crate::theme::border())
                    .border_color(t.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(SPACE_2)
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(SPACE_1H)
                            .child(div().size(px(7.)).rounded_full().bg(dot_color).flex_none())
                            .child(
                                ui::text(
                                    t!("Live with {agent}", agent = active.agent_name.clone()),
                                    TEXT_XS,
                                    FontWeight::SEMIBOLD,
                                )
                                .text_color(t.text_primary)
                                .truncate(),
                            )
                            .child(
                                ui::text(elapsed, TEXT_2XS_H, FontWeight::MEDIUM)
                                    .font_features(theme::tabular())
                                    .text_color(t.text_tertiary),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(SPACE_1)
                            .child(
                                BaseButton::new("live-call-captions")
                                    .accessibility_label(t!("Toggle live captions"))
                                    .h(px(24.))
                                    .px(SPACE_1H)
                                    .rounded(theme::radius_1())
                                    .bg(if active.captions_on {
                                        Hsla {
                                            a: 0.16,
                                            ..t.accent
                                        }
                                    } else {
                                        gpui_kit::transparent_black()
                                    })
                                    .hover(move |s| s.bg(t.surface_hover))
                                    .tooltip(ui::tooltip(t!("Live captions")))
                                    .on_click({
                                        let bench = bench.clone();
                                        move |_, _, cx| {
                                            bench
                                                .update(cx, |bench, cx| {
                                                    bench.toggle_live_captions(cx)
                                                })
                                                .ok();
                                        }
                                    })
                                    .child(
                                        ui::text("CC", TEXT_2XS, FontWeight::SEMIBOLD).text_color(
                                            if active.captions_on {
                                                t.accent
                                            } else {
                                                t.text_tertiary
                                            },
                                        ),
                                    ),
                            )
                            .child(
                                IconButton::new(
                                    "live-call-minimize-top",
                                    Icon::Minimize,
                                    t!("Minimize call"),
                                )
                                .small()
                                .on_click({
                                    let bench = bench.clone();
                                    move |_, _, cx| {
                                        bench
                                            .update(cx, |bench, cx| {
                                                bench.minimize_live_call(true, cx)
                                            })
                                            .ok();
                                    }
                                }),
                            ),
                    ),
            )
            .child(
                // Center Cymatics orb + phase label + optional agent status pill.
                div()
                    .px(SPACE_3)
                    .pt(SPACE_3)
                    .pb(SPACE_2H)
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(SPACE_2)
                    .child(
                        div()
                            .id("live-call-orb-tap")
                            .rounded_full()
                            .tooltip(ui::tooltip(match active.phase {
                                VoiceCallPhase::Speaking => t!("Tap to interrupt"),
                                VoiceCallPhase::Muted => t!("Tap to unmute"),
                                _ => t!("Listening"),
                            }))
                            .clicks({
                                let bench = bench.clone();
                                move |_, _, cx| {
                                    bench
                                        .update(cx, |bench, cx| bench.barge_in_live_call(cx))
                                        .ok();
                                }
                            })
                            .child(cymatics_orb(active.phase, phase_t, 152., cx)),
                    )
                    .child(
                        ui::text(active.phase.label(), TEXT_SM, FontWeight::SEMIBOLD)
                            .text_color(phase_color),
                    )
                    .when_some(active.status_text.clone(), |col, status| {
                        col.child(
                            div()
                                .px(SPACE_2)
                                .py(px(3.))
                                .rounded_full()
                                .bg(t.surface_raised)
                                .border(crate::theme::border())
                                .border_color(t.border)
                                .flex()
                                .items_center()
                                .gap(SPACE_1H)
                                .child(div().size(px(5.)).rounded_full().bg(t.warn))
                                .child(
                                    ui::text(status, TEXT_2XS_H, FontWeight::MEDIUM)
                                        .text_color(t.text_secondary),
                                ),
                        )
                    }),
            )
            .when(active.captions_on, |card| {
                card.child(
                    div()
                        .mx(SPACE_3)
                        .mb(SPACE_2H)
                        .px(SPACE_2H)
                        .py(SPACE_2)
                        .rounded(theme::radius_2())
                        .bg(Hsla {
                            a: 0.45,
                            ..t.surface_raised
                        })
                        .border(crate::theme::border())
                        .border_color(t.border)
                        .flex()
                        .flex_col()
                        .gap(SPACE_1)
                        .when_some(active.caption_prev.clone(), |box_, prev| {
                            box_.child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .text_size(px(11.5))
                                    .line_height(px(16.))
                                    .text_color(t.text_tertiary)
                                    .child(prev),
                            )
                        })
                        .child(match active.caption_now.clone() {
                            Some(now) => div()
                                .w_full()
                                .min_w_0()
                                .flex()
                                .items_baseline()
                                .gap(SPACE_1H)
                                .when_some(active.speaker_now.clone(), |line, speaker| {
                                    line.child(
                                        ui::text(speaker, TEXT_2XS_H, FontWeight::SEMIBOLD)
                                            .text_color(t.accent)
                                            .flex_none(),
                                    )
                                })
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(12.))
                                        .line_height(px(17.))
                                        .text_color(t.text_primary)
                                        .child(now),
                                )
                                .into_any_element(),
                            None => div()
                                .w_full()
                                .min_w_0()
                                .text_size(px(11.5))
                                .line_height(px(16.))
                                .text_color(t.text_tertiary)
                                .child(t!(
                                    "Speak naturally to {agent}. Tap the orb to interrupt anytime.",
                                    agent = active.agent_name.clone()
                                ))
                                .into_any_element(),
                        }),
                )
            })
            .child(
                // Footer action buttons: Mute, Minimize, red End circle.
                div()
                    .px(SPACE_3)
                    .py(SPACE_2H)
                    .border_t(crate::theme::border())
                    .border_color(t.border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(SPACE_2H)
                    .child(
                        BaseButton::new("live-call-mute")
                            .accessibility_label(if active.muted {
                                t!("Unmute microphone")
                            } else {
                                t!("Mute microphone")
                            })
                            .h(px(34.))
                            .px(SPACE_3)
                            .rounded_full()
                            .bg(if active.muted {
                                Hsla { a: 0.18, ..t.warn }
                            } else {
                                t.surface_raised
                            })
                            .border(crate::theme::border())
                            .border_color(if active.muted { t.warn } else { t.border })
                            .hover(move |s| s.bg(t.surface_hover))
                            .flex()
                            .items_center()
                            .gap(SPACE_1H)
                            .on_click({
                                let bench = bench.clone();
                                move |_, _, cx| {
                                    bench
                                        .update(cx, |bench, cx| bench.toggle_live_call_mute(cx))
                                        .ok();
                                }
                            })
                            .child(ui::icon(Icon::Mic, 14.).text_color(if active.muted {
                                t.warn
                            } else {
                                t.text_primary
                            }))
                            .child(
                                ui::text(
                                    if active.muted {
                                        t!("Muted")
                                    } else {
                                        t!("Mute")
                                    },
                                    TEXT_XS,
                                    FontWeight::MEDIUM,
                                )
                                .text_color(if active.muted {
                                    t.warn
                                } else {
                                    t.text_primary
                                }),
                            ),
                    )
                    .child(
                        BaseButton::new("live-call-minimize")
                            .accessibility_label(t!("Minimize"))
                            .h(px(34.))
                            .px(SPACE_2H)
                            .rounded_full()
                            .bg(t.surface_raised)
                            .border(crate::theme::border())
                            .border_color(t.border)
                            .hover(move |s| s.bg(t.surface_hover))
                            .flex()
                            .items_center()
                            .gap(SPACE_1)
                            .on_click({
                                let bench = bench.clone();
                                move |_, _, cx| {
                                    bench
                                        .update(cx, |bench, cx| bench.minimize_live_call(true, cx))
                                        .ok();
                                }
                            })
                            .child(ui::icon(Icon::Minimize, 13.).text_color(t.text_secondary))
                            .child(
                                ui::text(t!("Minimize"), TEXT_XS, FontWeight::MEDIUM)
                                    .text_color(t.text_secondary),
                            ),
                    )
                    .child(
                        BaseButton::new("live-call-end")
                            .accessibility_label(t!("End live call"))
                            .size(px(36.))
                            .rounded_full()
                            .bg(t.danger)
                            .hover(move |s| s.opacity(0.88))
                            .flex()
                            .items_center()
                            .justify_center()
                            .tooltip(ui::tooltip(t!("End call")))
                            .on_click(move |_, window, cx| {
                                bench
                                    .update(cx, |bench, cx| bench.end_live_call(window, cx))
                                    .ok();
                            })
                            .child(ui::icon(Icon::Close, 15.).text_color(t.surface_sunken)),
                    ),
            )
            .into_any_element()
    }
}

/// Slim 36px Minimized Call Bar docked cleanly above the composer so the person can keep browsing
/// chat, diffs, and artifacts while on a live call.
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let live = self.call.read(cx);
        let Some(active) = live.active() else {
            return div().into_any_element();
        };
        if !active.minimized {
            return div().into_any_element();
        }
        let elapsed = format_elapsed_ms(live.elapsed_ms());
        let phase_t = live.phase_t();
        let active = active.clone();
        let t = Tokens::get(cx).clone();
        let bench = self.bench.clone();
        let dot_color = match active.phase {
            VoiceCallPhase::Muted => t.text_disabled,
            VoiceCallPhase::Thinking => t.warn,
            _ => t.live,
        };

        div()
            .w_full()
            .px(crate::theme::SPACE_4)
            .pb(SPACE_2)
            .flex()
            .justify_center()
            .child(
                div()
                    .id("voice-minimized-call-bar")
                    .w_full()
                    .max_w(crate::chat::column::composer(cx))
                    .h(px(36.))
                    .px(SPACE_3)
                    .rounded(theme::radius_2())
                    .bg(t.surface_composer)
                    .border(crate::theme::border())
                    .border_color(Hsla {
                        a: 0.30,
                        ..t.accent
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(SPACE_2)
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(SPACE_2)
                            .child(div().size(px(7.)).rounded_full().bg(dot_color).flex_none())
                            .child(waveform_bars(
                                &[6., 11., 14., 9.],
                                2.,
                                2.,
                                if active.muted {
                                    t.text_disabled
                                } else {
                                    t.accent
                                },
                                (!active.muted).then_some(phase_t),
                            ))
                            .child(
                                ui::text(
                                    t!("Live with {agent}", agent = active.agent_name.clone()),
                                    TEXT_XS,
                                    FontWeight::SEMIBOLD,
                                )
                                .text_color(t.text_primary)
                                .truncate(),
                            )
                            .child(
                                ui::text("·", TEXT_XS, FontWeight::NORMAL)
                                    .text_color(t.text_disabled),
                            )
                            .child(
                                ui::text(active.phase.label(), TEXT_XS, FontWeight::NORMAL)
                                    .text_color(t.text_secondary),
                            )
                            .child(
                                ui::text("·", TEXT_XS, FontWeight::NORMAL)
                                    .text_color(t.text_disabled),
                            )
                            .child(
                                ui::text(elapsed, TEXT_XS, FontWeight::MEDIUM)
                                    .font_features(theme::tabular())
                                    .text_color(t.text_tertiary),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(SPACE_1H)
                            .child(
                                IconButton::new(
                                    "minimized-call-mute",
                                    Icon::Mic,
                                    if active.muted {
                                        t!("Unmute")
                                    } else {
                                        t!("Mute")
                                    },
                                )
                                .small()
                                .pressed(active.muted)
                                .when(active.muted, |btn| btn.tint(t.warn))
                                .on_click({
                                    let bench = bench.clone();
                                    move |_, _, cx| {
                                        bench
                                            .update(cx, |bench, cx| bench.toggle_live_call_mute(cx))
                                            .ok();
                                    }
                                }),
                            )
                            .child(
                                BaseButton::new("minimized-call-open")
                                    .h(px(24.))
                                    .px(SPACE_2)
                                    .rounded(theme::radius_1())
                                    .bg(t.surface_raised)
                                    .border(crate::theme::border())
                                    .border_color(t.border)
                                    .hover(move |s| s.bg(t.surface_hover))
                                    .flex()
                                    .items_center()
                                    .on_click({
                                        let bench = bench.clone();
                                        move |_, _, cx| {
                                            bench
                                                .update(cx, |bench, cx| {
                                                    bench.minimize_live_call(false, cx)
                                                })
                                                .ok();
                                        }
                                    })
                                    .child(
                                        ui::text(t!("Open"), TEXT_2XS_H, FontWeight::MEDIUM)
                                            .text_color(t.text_primary),
                                    ),
                            )
                            .child(
                                BaseButton::new("minimized-call-end")
                                    .h(px(24.))
                                    .px(SPACE_2)
                                    .rounded(theme::radius_1())
                                    .bg(Hsla {
                                        a: 0.16,
                                        ..t.danger
                                    })
                                    .hover(move |s| {
                                        s.bg(Hsla {
                                            a: 0.28,
                                            ..t.danger
                                        })
                                    })
                                    .flex()
                                    .items_center()
                                    .on_click(move |_, window, cx| {
                                        bench
                                            .update(cx, |bench, cx| bench.end_live_call(window, cx))
                                            .ok();
                                    })
                                    .child(
                                        ui::text(t!("End"), TEXT_2XS_H, FontWeight::SEMIBOLD)
                                            .text_color(t.danger),
                                    ),
                            ),
                    ),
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
        .child(waveform_bars(&[4., 8., 5.], 1.5, 1.5, t.accent, None))
        .child(ui::text(t!("Live"), TEXT_2XS, FontWeight::SEMIBOLD).text_color(t.accent))
        .into_any_element()
}

/// Primary morphing Live Call button shown in the composer when the draft is empty (or compact
/// trigger alongside Mic when drafting).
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
    let bar_color = if active || primary {
        t.surface_sunken
    } else {
        t.text_secondary
    };
    let mut btn = BaseButton::new(id)
        .accessibility_label(label)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .tooltip(ui::tooltip(label))
        .on_click(move |_, window, cx| on_click(window, cx));

    if primary {
        btn = btn
            .ml(px(3.))
            .size(px(30.))
            .rounded(theme::radius_2())
            .bg(if active { t.live } else { t.accent })
            .hover(|s| s.opacity(0.90));
    } else {
        btn = btn
            .h(px(31.))
            .w(px(31.))
            .rounded(theme::radius_2())
            .when(active, |b| {
                b.bg(Hsla {
                    a: 0.18,
                    ..t.accent
                })
            })
            .hover(move |s| s.bg(t.surface_hover));
    }

    btn.child(waveform_bars(
        &[6., 11., 14., 10., 6.],
        1.8,
        1.8,
        if !primary && active {
            t.accent
        } else {
            bar_color
        },
        None,
    ))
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
