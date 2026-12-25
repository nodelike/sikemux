//! What the window shows while the core is not there: the mark while it opens,
//! and a word on what is happening when that takes a while or the connection
//! drops. The window reconnects by itself, so neither asks anything.

use std::time::Duration;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, white, AnyElement, Context, Hsla, InteractiveElement, IntoElement, ParentElement,
    Styled,
};

use crate::core::RestartPhase;
use crate::icons::Icon;
use crate::theme::{Tokens, SPACE_1H, SPACE_2, SPACE_3H, TEXT_SM};
use crate::ui;
use crate::workbench::Workbench;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum StuckStatus {
    Idle,
    Restarting(RestartPhase),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Stuck {
    pub(crate) pid: u32,
    pub(crate) status: StuckStatus,
    pub(crate) generation: u64,
}

/// How long a stuck-core restart may stay in progress before the button re-enables for retry.
const RESTART_TIMEOUT: Duration = Duration::from_secs(12);

/// How the window stands with its core: which version answered, and why it does not now.
#[derive(Clone, Default)]
pub struct Connection {
    pub(crate) version: String,
    pub(crate) lost: Option<String>,
    /// The core stopped on purpose, so it waits for the person to start it again.
    pub(crate) stopped: bool,
    /// The core holding the socket stopped answering, by its process id and restart progress.
    pub(crate) stuck: Option<Stuck>,
    /// Opening has taken long enough to show the mark.
    pub(crate) boot_shown: bool,
    /// Opening has taken long enough to say what the window waits for.
    pub(crate) slow_start: bool,
}

impl Connection {
    /// The core at `version` answered. Says whether it is the first to answer this window.
    pub fn connected(&mut self, version: String) -> bool {
        let first = self.version.is_empty();
        self.version = version;
        self.lost = None;
        self.stopped = false;
        self.stuck = None;
        first
    }

    pub fn lose(&mut self, reason: String) {
        self.lost = Some(reason);
    }

    pub fn stop(&mut self) {
        self.lost = None;
        self.stopped = true;
    }

    pub fn hang(&mut self, pid: u32) {
        self.lost = None;
        let generation = self
            .stuck
            .as_ref()
            .map_or(0, |stuck| stuck.generation.wrapping_add(1));
        self.stuck = Some(Stuck {
            pid,
            status: StuckStatus::Idle,
            generation,
        });
    }

    pub fn begin_restart(&mut self) -> Option<u64> {
        let stuck = self.stuck.as_mut()?;
        stuck.generation = stuck.generation.wrapping_add(1);
        stuck.status = StuckStatus::Restarting(RestartPhase::Stopping);
        Some(stuck.generation)
    }

    pub fn restart_phase(&mut self, pid: u32, phase: RestartPhase) {
        self.lost = None;
        match &mut self.stuck {
            Some(stuck) => {
                stuck.pid = pid;
                stuck.status = StuckStatus::Restarting(phase);
            }
            None => {
                self.stuck = Some(Stuck {
                    pid,
                    status: StuckStatus::Restarting(phase),
                    generation: 0,
                });
            }
        }
    }

    pub fn restart_failed(&mut self, pid: u32, reason: String) {
        self.lost = None;
        let generation = self
            .stuck
            .as_ref()
            .map_or(0, |stuck| stuck.generation.wrapping_add(1));
        self.stuck = Some(Stuck {
            pid,
            status: StuckStatus::Failed(reason),
            generation,
        });
    }

    pub fn restart_timed_out(&mut self, generation: u64) -> bool {
        let Some(stuck) = &mut self.stuck else {
            return false;
        };
        if stuck.generation != generation || !matches!(stuck.status, StuckStatus::Restarting(_)) {
            return false;
        }
        stuck.status = StuckStatus::Failed(
            t!("Restart timed out. Open core.log or try restarting again.").to_owned(),
        );
        true
    }
}

/// An opening that finishes within this shows only the window's ground, so it never flashes.
const SHOW_MARK_AFTER: Duration = Duration::from_millis(400);
/// An opening still going after this says what it waits on.
const NAME_THE_WAIT_AFTER: Duration = Duration::from_millis(3000);

impl Workbench {
    /// Shows the mark once opening has taken [`SHOW_MARK_AFTER`], and says what the window
    /// waits for once it has taken [`NAME_THE_WAIT_AFTER`].
    pub fn wait_patiently(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SHOW_MARK_AFTER).await;
            let _ = this.update(cx, |bench, cx| {
                bench.connection.boot_shown = true;
                cx.notify();
            });
            cx.background_executor()
                .timer(NAME_THE_WAIT_AFTER - SHOW_MARK_AFTER)
                .await;
            let _ = this.update(cx, |bench, cx| {
                bench.connection.slow_start = true;
                cx.notify();
            });
        })
        .detach();
    }
}

fn mark_with(
    words: Option<String>,
    detail: Option<String>,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let t = Tokens::get(cx).clone();
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(SPACE_3H)
        .child(ui::icon(Icon::Logo, 44.).text_color(t.accent))
        .when_some(words, |column, words| {
            column.child(
                div()
                    .text_size(crate::theme::ui_text(TEXT_SM))
                    .text_color(t.text_secondary)
                    .child(words),
            )
        })
        .when_some(detail, |column, detail| {
            column.child(
                ui::meta(detail, cx)
                    .max_w(px(420.))
                    .text_center()
                    .whitespace_normal(),
            )
        })
}

/// Covers the window until the core's first view arrives.
pub fn opening(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    if bench.this_view().is_some() {
        return None;
    }
    let t = Tokens::get(cx).clone();
    let words = bench
        .connection
        .slow_start
        .then_some(if bench.connection.version.is_empty() {
            t!("Waiting for Sikemux to start")
        } else {
            t!("Opening your workspace")
        });
    let why = bench
        .connection
        .lost
        .clone()
        .filter(|_| bench.connection.slow_start);
    let mark = div()
        .relative()
        .child(ui::icon(Icon::Logo, 34.).text_color(white()).opacity(0.9))
        .when_some(words, |mark, words| {
            mark.child(
                div()
                    .absolute()
                    .top(px(34. + 14.))
                    .left(px(17.))
                    .w(px(0.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(SPACE_1H)
                    .child(
                        div()
                            .flex_none()
                            .whitespace_nowrap()
                            .text_size(crate::theme::ui_text(TEXT_SM))
                            .text_color(t.text_secondary)
                            .child(words),
                    )
                    .when_some(why, |column, why| {
                        column.child(
                            ui::meta(why, cx)
                                .flex_none()
                                .w(px(420.))
                                .text_center()
                                .whitespace_normal(),
                        )
                    }),
            )
        });
    Some(
        div()
            .id("opening")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(t.surface_sunken)
            .occlude()
            .when(bench.connection.boot_shown, |cover| cover.child(mark))
            .into_any_element(),
    )
}

/// Covers the workspace while the connection to the core is down.
pub fn reconnecting(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let reason = bench
        .connection
        .lost
        .clone()
        .filter(|_| bench.this_view().is_some())?;
    let t = Tokens::get(cx).clone();
    Some(
        div()
            .id("reconnecting")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(Hsla {
                a: 0.82,
                ..t.surface_sunken
            })
            .occlude()
            .child(mark_with(
                Some(t!("Lost Sikemux, reconnecting").to_owned()),
                Some(reason),
                cx,
            ))
            .into_any_element(),
    )
}

/// Covers the workspace while the core is stopped on purpose, with the one way back: starting it.
pub fn stopped(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    if !bench.connection.stopped || bench.this_view().is_none() {
        return None;
    }
    let t = Tokens::get(cx).clone();
    Some(
        div()
            .id("stopped")
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(18.))
            .bg(Hsla {
                a: 0.82,
                ..t.surface_sunken
            })
            .occlude()
            .child(mark_with(
                Some(t!("Sikemux is stopped").to_owned()),
                Some(t!("Its terminals and agents stopped with it.").to_owned()),
                cx,
            ))
            .child(
                ui::Button::new("start-core", t!("Start Sikemux"), ui::Variant::Primary).on_click(
                    cx.listener(|bench, _, _, _| {
                        let _ = bench.asks.send(crate::core::Ask::StartCore);
                    }),
                ),
            )
            .into_any_element(),
    )
}

/// Covers the window while a core that stopped answering holds the socket, with the one way
/// out: ending it so another starts.
pub fn stuck(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let stuck = bench.connection.stuck.as_ref()?;
    let pid = stuck.pid;
    let restarting = matches!(stuck.status, StuckStatus::Restarting(_));
    let button_label = match &stuck.status {
        StuckStatus::Idle => t!("Restart Sikemux"),
        StuckStatus::Restarting(RestartPhase::Stopping) => t!("Stopping core…"),
        StuckStatus::Restarting(RestartPhase::ForceStopping) => t!("Force-stopping core…"),
        StuckStatus::Restarting(RestartPhase::Starting) => t!("Starting Sikemux…"),
        StuckStatus::Failed(_) => t!("Try restarting again"),
    };
    let detail = match &stuck.status {
        StuckStatus::Failed(reason) => reason.clone(),
        _ => t!(
            "Its core (pid {pid}) is still running but stopped responding. Restarting it ends its terminals; chats pick up where they were.",
            pid = pid
        ),
    };
    let log_path = crate::core::logs_dir().map(|dir| {
        let file = dir.join("core.log");
        if file.exists() {
            file
        } else {
            dir
        }
    });
    let t = Tokens::get(cx).clone();
    Some(
        div()
            .id("stuck")
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(18.))
            .bg(t.surface_sunken)
            .occlude()
            .child(mark_with(
                Some(t!("Sikemux is not answering").to_owned()),
                Some(detail),
                cx,
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(
                        ui::Button::new("restart-core", button_label, ui::Variant::Primary)
                            .disabled(restarting)
                            .on_click(cx.listener(|bench, _, _, cx| {
                                let Some(generation) = bench.connection.begin_restart() else {
                                    return;
                                };
                                let _ = bench.asks.send(crate::core::Ask::StartCore);
                                cx.spawn(async move |this, cx| {
                                    cx.background_executor().timer(RESTART_TIMEOUT).await;
                                    let _ = this.update(cx, |bench, cx| {
                                        if bench.connection.restart_timed_out(generation) {
                                            cx.notify();
                                        }
                                    });
                                })
                                .detach();
                                cx.notify();
                            })),
                    )
                    .when_some(log_path, |row, path| {
                        row.child(
                            ui::Button::new(
                                "open-core-log",
                                t!("Open core.log"),
                                ui::Variant::Outline,
                            )
                            .on_click(move |_, _, cx| cx.reveal_path(&path)),
                        )
                    }),
            )
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stuck_restart_transitions_and_ignores_stale_timeouts() {
        let mut conn = Connection::default();
        conn.hang(892);
        let gen1 = conn.begin_restart().expect("first restart");
        assert_eq!(
            conn.stuck.as_ref().map(|s| &s.status),
            Some(&StuckStatus::Restarting(RestartPhase::Stopping))
        );

        conn.restart_phase(892, RestartPhase::ForceStopping);
        assert_eq!(
            conn.stuck.as_ref().map(|s| &s.status),
            Some(&StuckStatus::Restarting(RestartPhase::ForceStopping))
        );

        assert!(conn.restart_timed_out(gen1));
        assert!(matches!(
            conn.stuck.as_ref().map(|s| &s.status),
            Some(StuckStatus::Failed(_))
        ));

        let gen2 = conn.begin_restart().expect("retry restart");
        assert_ne!(gen1, gen2);
        assert!(!conn.restart_timed_out(gen1));
        assert_eq!(
            conn.stuck.as_ref().map(|s| &s.status),
            Some(&StuckStatus::Restarting(RestartPhase::Stopping))
        );

        conn.connected("0.6.2".into());
        assert!(conn.stuck.is_none());
    }
}
