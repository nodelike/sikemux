//! Opening a running process to the person's other devices, or to anyone, through Tailscale: the
//! card beside its row, the title bar's badge while a public link is live, and the word that its
//! links closed when it stopped.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::{Button as BaseButton, Popover};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    actions, anchored, canvas, deferred, div, point, px, white, Anchor, AnchoredPositionMode,
    AnimationExt, AnyElement, App, Bounds, ClipboardItem, Context, Div, FocusHandle, FontWeight,
    Hsla, InteractiveElement, IntoElement, KeyBinding, ParentElement, Pixels, SharedString,
    StatefulInteractiveElement, Styled, Task, WeakEntity, Window,
};
use qrcodegen::{QrCode, QrCodeEcc};
use sikemux_calls::call;
use sikemux_calls::spare::NewTerminal;
use sikemux_calls::tailscale::{
    TailscaleFunnelStartParams, TailscaleFunnelStopParams, TailscaleShareOutcome,
    TailscaleShareStartParams, TailscaleShareStopParams,
};
use sikemux_calls::tasks::RunView;
use sikemux_view::tailscale::{
    HostBlockedHint, ProcessShare, ProcessShareSummary, ShareBlocker, ShareBlockerKind,
    TailscaleState,
};
use sikemux_wire::protocol::SessionId;
use sikemux_wire::terminal::TerminalInput;

use crate::core::{Ask, Target, TerminalAsk};
use crate::hosts::Place;
use crate::icons::Icon;
use crate::keyboard::TakesKeys;
use crate::theme::{
    self, radius_2, radius_3, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, SPACE_3H,
    TEXT_2XS, TEXT_2XS_H, TEXT_3XS_H, TEXT_SM, TEXT_XS,
};
use crate::ui::{self, Button, IconButton, Variant};
use crate::workbench::{PartSet, Workbench};
use crate::{motion, toast};

actions!(process_share, [CloseShareCard]);

const CONTEXT: &str = "ShareCard";
const CARD_WIDTH: f32 = 336.;
const QR_PLATE: f32 = 92.;
/// The white a phone's camera needs around the code.
const QR_QUIET: f32 = 7.;
const COPIED_FOR: Duration = Duration::from_millis(1800);
/// How often a start is tried again while the person changes something in Tailscale, and how
/// many times before it gives up: nothing says when a Linux host lets Sikemux in.
const RETRY_EVERY: Duration = Duration::from_secs(3);
const RETRIES: u32 = 200;

pub fn install(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", CloseShareCard, Some(CONTEXT))]);
}

/// A run, and the host it runs on.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Process {
    place: Place,
    execution: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Link {
    /// Open to the tailnet alone.
    Private,
    /// Open to the internet.
    Public,
}

/// What a process's card is in the middle of. With none it shows the links as they are.
enum Step {
    Opening {
        link: Link,
        _asked: Task<()>,
    },
    /// Asking whether the person means to put it on the internet.
    Confirming,
    /// Tailscale needs something first, which `waiting` keeps trying past.
    Blocked {
        link: Link,
        blocker: ShareBlocker,
        waiting: Option<Task<()>>,
    },
    Failed {
        link: Link,
        error: String,
    },
    Ending(Link),
}

#[derive(Default)]
pub(crate) struct ProcessShares {
    /// The process whose card is open beside its row.
    open: Option<Process>,
    /// Whether the title bar's badge shows its links.
    badge_open: bool,
    steps: HashMap<Process, Step>,
    /// The text just copied, until its button says so no more.
    copied: Option<(String, Task<()>)>,
    /// When the last closed links this window has told of closed.
    told_until: Option<u64>,
    /// Where the open card's row is, whose own buttons close the card.
    row: Rc<Cell<Bounds<Pixels>>>,
    focus: Option<FocusHandle>,
}

impl ProcessShares {
    fn is_open(&self, process: &Process) -> bool {
        self.open.as_ref() == Some(process)
    }

    fn in_view(&self, process: &Process) -> bool {
        self.badge_open || self.is_open(process)
    }

    /// Forgets what `process` was in the middle of, other than what goes on without the person:
    /// a public link never opens after they have looked away from what stood in its way.
    fn let_go(&mut self, process: &Process) {
        let goes_on = matches!(
            self.steps.get(process),
            Some(
                Step::Opening { .. }
                    | Step::Ending(_)
                    | Step::Blocked {
                        link: Link::Private,
                        waiting: Some(_),
                        ..
                    }
            )
        );
        if !goes_on {
            self.steps.remove(process);
        }
    }
}

/// A process with a public link, as the title bar lists it.
struct Published {
    process: Process,
    label: String,
    share: ProcessShareSummary,
}

fn summary_of(share: &ProcessShare) -> ProcessShareSummary {
    ProcessShareSummary {
        local_port: share.local_port,
        private_url: share.private_url.clone(),
        public_url: share.public_url.clone(),
        public_started_at: share.public_started_at,
        host_blocked_hint: share.host_blocked_hint.clone(),
    }
}

fn name_of(listed: &RunView) -> String {
    let run = &listed.run;
    run.label.clone().unwrap_or_else(|| run.task_id.clone())
}

/// This host's public links, and those of the host in front.
fn published(bench: &Workbench) -> Vec<Published> {
    let here = (bench.reads.tailscale.shares.iter())
        .filter(|share| share.public_url.is_some())
        .map(|share| Published {
            process: Process {
                place: Place::This,
                execution: share.execution_id.clone(),
            },
            label: share.label.clone(),
            share: summary_of(share),
        });
    let place = bench.place();
    let there = (bench.feeds.in_front().runs.iter())
        .filter(|listed| place != Place::This && listed.run.status.is_active())
        .filter_map(|listed| {
            let share = listed.share.clone()?;
            share.public_url.as_ref()?;
            Some(Published {
                process: Process {
                    place: place.clone(),
                    execution: listed.run.execution_id.clone(),
                },
                label: name_of(listed),
                share,
            })
        });
    here.chain(there).collect()
}

impl Workbench {
    fn share_target(&self, process: &Process) -> Target {
        Target::new(&self.asks, process.place.clone())
    }

    fn redraw_shares(&self, cx: &mut Context<Self>) {
        self.parts.redraw_set(PartSet::AGENTS | PartSet::BAR, cx);
    }

    fn process_links(&self, process: &Process) -> Option<&ProcessShareSummary> {
        (self.feeds.at(&process.place)?.runs.iter())
            .find(|listed| listed.run.execution_id == process.execution)?
            .share
            .as_ref()
    }

    /// Opens the card beside `process`'s row, starting its private link when it has none, or
    /// closes it.
    fn toggle_share_card(&mut self, process: Process, window: &mut Window, cx: &mut Context<Self>) {
        let was_open = self.process_shares.is_open(&process);
        self.close_share_card(cx);
        if was_open {
            return;
        }
        let focus = (self.process_shares.focus).get_or_insert_with(|| cx.focus_handle());
        window.focus(focus, cx);
        self.process_shares.open = Some(process.clone());
        let fresh = self.process_links(&process).is_none()
            && !self.process_shares.steps.contains_key(&process);
        if fresh {
            self.open_link(&process, Link::Private, false, cx);
        }
        self.redraw_shares(cx);
    }

    pub(crate) fn close_share_card(&mut self, cx: &mut Context<Self>) {
        let Some(process) = self.process_shares.open.take() else {
            return;
        };
        self.process_shares.let_go(&process);
        self.redraw_shares(cx);
    }

    fn badge_opened(&mut self, open: bool, cx: &mut Context<Self>) {
        self.process_shares.badge_open = open;
        if !open {
            for shown in published(self) {
                if !self.process_shares.is_open(&shown.process) {
                    self.process_shares.let_go(&shown.process);
                }
            }
        }
        self.redraw_shares(cx);
    }

    fn share_step(&mut self, process: &Process, step: Option<Step>, cx: &mut Context<Self>) {
        match step {
            Some(step) => self.process_shares.steps.insert(process.clone(), step),
            None => self.process_shares.steps.remove(process),
        };
        let shows_nothing = !self.process_shares.steps.contains_key(process)
            && self.process_shares.is_open(process)
            && self.process_links(process).is_none();
        if shows_nothing {
            self.process_shares.open = None;
        }
        self.redraw_shares(cx);
    }

    fn open_link(
        &mut self,
        process: &Process,
        link: Link,
        acknowledge_cert_log: bool,
        cx: &mut Context<Self>,
    ) {
        let asked = ask_link(
            &self.share_target(process),
            process,
            link,
            acknowledge_cert_log,
        );
        let answered = process.clone();
        let _asked = cx.spawn(async move |bench, cx| {
            let answer = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                bench.link_answered(&answered, link, answer, cx)
            });
        });
        self.share_step(process, Some(Step::Opening { link, _asked }), cx);
    }

    fn link_answered(
        &mut self,
        process: &Process,
        link: Link,
        answer: Result<TailscaleShareOutcome, String>,
        cx: &mut Context<Self>,
    ) {
        let in_view = self.process_shares.in_view(process);
        let step = match answer {
            Ok(outcome) => {
                if let Some(share) = outcome.share {
                    self.keep_share(process, Some(share));
                }
                (outcome.blocker)
                    .filter(|_| in_view)
                    .map(|blocker| Step::Blocked {
                        link,
                        blocker,
                        waiting: None,
                    })
            }
            Err(error) if in_view => Some(Step::Failed { link, error }),
            Err(error) => {
                self.notify(toast::error(error), cx);
                None
            }
        };
        self.share_step(process, step, cx);
    }

    /// Tries the blocked link again every few seconds, while the person changes in Tailscale
    /// what stands in its way.
    fn wait_out(&mut self, process: &Process, cx: &mut Context<Self>) {
        let target = self.share_target(process);
        let Some(Step::Blocked {
            link,
            blocker,
            waiting,
        }) = self.process_shares.steps.get_mut(process)
        else {
            return;
        };
        let (link, kind) = (*link, blocker.kind);
        // Its words already say the host's name will be listed.
        let told_of_logs = kind == ShareBlockerKind::HttpsDisabled;
        let process = process.clone();
        *waiting = Some(cx.spawn(async move |bench, cx| {
            for _ in 0..RETRIES {
                cx.background_executor().timer(RETRY_EVERY).await;
                let answer = ask_link(&target, &process, link, told_of_logs).await;
                let still = answer.as_ref().is_ok_and(|outcome| {
                    (outcome.blocker.as_ref()).is_some_and(|blocker| blocker.kind == kind)
                });
                if !still {
                    let _ = bench.update(cx, |bench, cx| {
                        bench.link_answered(&process, link, answer, cx)
                    });
                    return;
                }
            }
            let _ = bench.update(cx, |bench, cx| {
                if let Some(Step::Blocked { waiting, .. }) =
                    bench.process_shares.steps.get_mut(&process)
                {
                    *waiting = None;
                }
                bench.redraw_shares(cx);
            });
        }));
        self.redraw_shares(cx);
    }

    fn end_link(&mut self, process: &Process, link: Link, cx: &mut Context<Self>) {
        let target = self.share_target(process);
        let process = process.clone();
        self.share_step(&process, Some(Step::Ending(link)), cx);
        cx.spawn(async move |bench, cx| {
            let execution_id = process.execution.clone();
            let ended = match link {
                Link::Private => target
                    .tailscale_share_stop(TailscaleShareStopParams { execution_id })
                    .await
                    .map(|_| None),
                Link::Public => target
                    .tailscale_funnel_stop(TailscaleFunnelStopParams { execution_id })
                    .await
                    .and_then(|outcome| match outcome.blocker {
                        Some(blocker) => Err(format!("{}: {}", blocker.title, blocker.detail)),
                        None => Ok(outcome.share),
                    }),
            };
            let _ = bench.update(cx, |bench, cx| {
                match ended {
                    Ok(left) => bench.keep_share(&process, left),
                    Err(error) => bench.notify(toast::error(error), cx),
                }
                bench.share_step(&process, None, cx);
            });
        })
        .detach();
    }

    /// Takes what a call answered into what the core last sent, ahead of its next word.
    fn keep_share(&mut self, process: &Process, share: Option<ProcessShare>) {
        if process.place == Place::This {
            let shares = &mut self.reads.tailscale.shares;
            shares.retain(|kept| kept.execution_id != process.execution);
            shares.extend(share.clone());
        }
        if self.feeds.at(&process.place).is_none() {
            return;
        }
        let runs = &mut self.feeds.at_mut(&process.place).runs;
        if let Some(listed) =
            (runs.iter_mut()).find(|listed| listed.run.execution_id == process.execution)
        {
            listed.share = share.as_ref().map(summary_of);
        }
    }

    /// Lets go of the cards of runs at `place` that ended or are shared no more.
    pub(crate) fn shares_follow_runs(&mut self, place: &Place) {
        let going: Vec<(&str, bool)> = (self.feeds.at(place).into_iter())
            .flat_map(|feed| &feed.runs)
            .filter(|listed| listed.run.status.is_active())
            .map(|listed| (listed.run.execution_id.as_str(), listed.share.is_some()))
            .collect();
        let shares = &mut self.process_shares;
        shares.steps.retain(|process, _| {
            process.place != *place || going.iter().any(|(id, _)| *id == process.execution)
        });
        let stale = shares.open.as_ref().is_some_and(|open| {
            open.place == *place
                && !shares.steps.contains_key(open)
                && !going.contains(&(open.execution.as_str(), true))
        });
        if stale {
            shares.open = None;
        }
    }

    /// Says which processes of this host stopped and took their links with them, once.
    pub(crate) fn tell_of_closed_links(&mut self, cx: &mut Context<Self>) {
        let closed = &self.reads.tailscale.stopped_shares;
        let newest = (closed.iter().map(|notice| notice.stopped_at))
            .max()
            .unwrap_or(0);
        let told = self.process_shares.told_until;
        self.process_shares.told_until = Some(newest.max(told.unwrap_or(0)));
        let Some(told) = told.filter(|_| self.is_primary) else {
            return;
        };
        for notice in closed.iter().filter(|notice| notice.stopped_at > told) {
            self.notify(toast::success(notice.message.clone()), cx);
        }
    }

    fn copy_shared(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        let settles = cx.spawn(async move |bench, cx| {
            cx.background_executor().timer(COPIED_FOR).await;
            let _ = bench.update(cx, |bench, cx| {
                bench.process_shares.copied = None;
                bench.redraw_shares(cx);
            });
        });
        self.process_shares.copied = Some((text, settles));
        self.redraw_shares(cx);
    }

    /// Opens a terminal on the host at `place` running `command`, which may ask for a password.
    fn run_for_share(&self, place: &Place, command: String, cx: &mut Context<Self>) {
        self.take_keys_when_shown(TakesKeys::Terminal, cx);
        let opens = (self.project())
            .filter(|project| self.place() == *place && self.runs_there(place, &project.id))
            .map(|project| NewTerminal {
                project: project.id.clone(),
                terminals: false,
                folder: None,
            })
            .unwrap_or_else(NewTerminal::loose);
        let target = Target::new(&self.asks, place.clone());
        let opened = target.request_typed::<call::NewTerminal>(opens);
        self.report(
            async move {
                let session = opened.await?;
                (session.parse::<SessionId>()).map_err(|error| error.to_string())
            },
            t!("Couldn't open a terminal"),
            move |_, session, _| {
                let text = format!("{command}\r");
                let input = TerminalAsk::Input(TerminalInput::Text { text });
                target.ask(Ask::Terminal(session, input));
            },
            cx,
        );
    }
}

fn ask_link(
    target: &Target,
    process: &Process,
    link: Link,
    acknowledge_cert_log: bool,
) -> impl std::future::Future<Output = Result<TailscaleShareOutcome, String>> {
    let target = target.clone();
    let execution_id = process.execution.clone();
    async move {
        match link {
            Link::Private => {
                let params = TailscaleShareStartParams {
                    execution_id,
                    port: None,
                    acknowledge_cert_log,
                };
                target.tailscale_share_start(params).await
            }
            Link::Public => {
                let params = TailscaleFunnelStartParams {
                    execution_id,
                    port: None,
                    acknowledge_cert_log,
                };
                target.tailscale_funnel_start(params).await
            }
        }
    }
}

fn process_in_front(bench: &Workbench, listed: &RunView) -> Process {
    Process {
        place: bench.place(),
        execution: listed.run.execution_id.clone(),
    }
}

pub(crate) fn card_open(bench: &Workbench, listed: &RunView) -> bool {
    (bench.process_shares.open.as_ref()).is_some_and(|open| {
        open.execution == listed.run.execution_id && open.place == bench.place()
    })
}

/// What a shared process's row says in place of its port: the port with Tailscale's mark, or
/// that it is public. A click opens its card.
pub(crate) fn row_note(
    bench: &Workbench,
    listed: &RunView,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let share = listed.share.as_ref()?;
    let t = Tokens::get(cx).clone();
    let process = process_in_front(bench, listed);
    let public = share.public_url.is_some();
    let note = BaseButton::new(SharedString::from(format!(
        "process-shared-{}",
        process.execution
    )))
    .accessibility_label(t!("Show sharing"))
    .when(!card_open(bench, listed), |note| {
        note.tooltip(ui::tooltip(t!("Show sharing")))
    })
    .flex_none()
    .flex()
    .items_center()
    .rounded(radius_2())
    .cursor_pointer()
    .on_click(cx.listener(move |bench, _, window, cx| {
        cx.stop_propagation();
        bench.toggle_share_card(process.clone(), window, cx);
    }));
    let note = match public {
        true => note
            .h(px(20.))
            .px(px(7.))
            .gap(px(5.))
            .bg(wash(&t))
            .hover(|note| note.bg(washline(&t)))
            .child(ui::icon(Icon::Earth, 12.).text_color(t.warn))
            .child(ui::text(t!("Public"), TEXT_2XS, FontWeight::SEMIBOLD).text_color(t.warn)),
        false => note
            .h(px(20.))
            .px(px(5.))
            .mr(px(-2.))
            .gap(px(5.))
            .hover(|note| note.bg(t.surface_active))
            .child(ui::icon(Icon::Tailscale, 11.).text_color(t.text_primary))
            .child(
                ui::mono(format!(":{}", share.local_port), TEXT_2XS, cx).text_color(t.text_primary),
            ),
    };
    Some(note.into_any_element())
}

/// The button on a process's row that opens it on the person's other devices, unless it already
/// is or this host has no Tailscale.
pub(crate) fn row_button(
    bench: &Workbench,
    listed: &RunView,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let process = process_in_front(bench, listed);
    let missing =
        process.place == Place::This && bench.reads.tailscale.state == TailscaleState::NotFound;
    if listed.share.is_some() || missing {
        return None;
    }
    Some(
        IconButton::new(
            SharedString::from(format!("process-share-{}", process.execution)),
            Icon::Tailscale,
            t!("Open {label} on my devices", label = name_of(listed)),
        )
        .small()
        .tipped(!card_open(bench, listed))
        .on_click(cx.listener(move |bench, _, window, cx| {
            cx.stop_propagation();
            bench.toggle_share_card(process.clone(), window, cx);
        }))
        .into_any_element(),
    )
}

/// `row` with its process's card beside it, while that is open.
pub(crate) fn with_card(
    bench: &Workbench,
    listed: &RunView,
    row: AnyElement,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    if !card_open(bench, listed) {
        return row;
    }
    let shares = &bench.process_shares;
    let process = process_in_front(bench, listed);
    let weak = cx.entity().downgrade();
    let content = body(
        shares,
        &process,
        &name_of(listed),
        listed.share.as_ref(),
        &weak,
        cx,
    );
    let row_bounds = shares.row.clone();
    let measured = shares.row.clone();
    let card = ui::float(cx)
        .id("share-card")
        .border_color(Tokens::get(cx).border_strong)
        .when_some(shares.focus.as_ref(), |card, focus| card.track_focus(focus))
        .key_context(CONTEXT)
        .on_action(cx.listener(|bench, _: &CloseShareCard, _, cx| bench.close_share_card(cx)))
        .on_mouse_down_out(
            cx.listener(move |bench, press: &gpui_kit::MouseDownEvent, _, cx| {
                if !row_bounds.get().contains(&press.position) {
                    bench.close_share_card(cx);
                }
            }),
        )
        .occlude()
        .w(px(CARD_WIDTH))
        .p(SPACE_3H)
        .child(content)
        .with_animation(
            "share-card-in",
            motion::entrance(motion::POP_UP),
            |card, shown| card.opacity(shown),
        );
    div()
        .relative()
        .child(
            canvas(move |bounds, _, _| measured.set(bounds), |_, _, _, _| {})
                .absolute()
                .size_full(),
        )
        .child(row)
        .child(
            div().absolute().top_0().left_0().child(
                deferred(
                    anchored()
                        .position_mode(AnchoredPositionMode::Local)
                        .position(point(px(-16.), px(-6.)))
                        .anchor(Anchor::TopRight)
                        .snap_to_window_with_margin(SPACE_2)
                        .child(card),
                )
                .with_priority(1),
            ),
        )
        .into_any_element()
}

/// The title bar's badge while anything is open to the internet, and the card that ends it.
pub(crate) fn chip(
    bench: &Workbench,
    roomy: bool,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let live = published(bench);
    let first = live.first()?;
    let t = Tokens::get(cx).clone();
    let label = match (live.len(), roomy) {
        (1, true) => t!("Public · {label}", label = first.label),
        (1, false) => t!("Public").to_owned(),
        (count, _) => t!("Public · {count}", count = count),
    };
    let names: Vec<&str> = live.iter().map(|shown| shown.label.as_str()).collect();
    let tip = t!("Open to the internet: {names}", names = names.join(", "));
    let (weak, told) = (cx.entity().downgrade(), cx.entity().downgrade());
    Some(
        Popover::new("public-chip")
            .anchor(Anchor::TopRight)
            .offset(SPACE_1H)
            .trigger_with(move |open, _, _| {
                BaseButton::new("public-chip-button")
                    .accessibility_label(tip.clone())
                    .h(px(22.))
                    .max_w(px(220.))
                    .px(SPACE_2)
                    .flex()
                    .items_center()
                    .gap(SPACE_1H)
                    .rounded(radius_2())
                    .cursor_pointer()
                    .bg(if open { washline(&t) } else { wash(&t) })
                    .hover(|chip| chip.bg(washline(&t)))
                    .when(!open, |chip| chip.tooltip(ui::tooltip(tip.clone())))
                    .child(ui::icon(Icon::Earth, 12.).text_color(t.warn))
                    .child(
                        ui::text(label.clone(), TEXT_2XS_H, FontWeight::SEMIBOLD)
                            .min_w_0()
                            .truncate()
                            .text_color(t.warn),
                    )
                    .into_any_element()
            })
            .on_open_change(move |open: &bool, _, cx| {
                let open = *open;
                let _ = told.update(cx, |bench, cx| bench.badge_opened(open, cx));
            })
            .content(move |_, window, cx| {
                crate::keyboard::keep_in_popover(&weak, window, cx);
                let Some(bench) = weak.upgrade() else {
                    return div().into_any_element();
                };
                let bench = bench.read(cx);
                let shares = &bench.process_shares;
                let live = published(bench);
                let card = ui::float(cx)
                    .border_color(Tokens::get(cx).border_strong)
                    .w(px(CARD_WIDTH))
                    .p(SPACE_3H);
                match live.as_slice() {
                    [only] => card.child(body(
                        shares,
                        &only.process,
                        &only.label,
                        Some(&only.share),
                        &weak,
                        cx,
                    )),
                    several => card
                        .flex()
                        .flex_col()
                        .gap(SPACE_2H)
                        .children((several.iter()).map(|shown| {
                            let card = Card::new(shares, &shown.process, &shown.label, &weak, cx);
                            card.live_box(&shown.share, Some(&shown.label))
                        })),
                }
                .into_any_element()
            })
            .into_any_element(),
    )
}

/// The amber behind what is open to the internet, and nothing else.
fn wash(t: &Tokens) -> Hsla {
    t.warn.opacity(if t.dark { 0.11 } else { 0.09 })
}

fn washline(t: &Tokens) -> Hsla {
    t.warn.opacity(0.26)
}

/// `text` as wrapping prose.
fn said(text: impl Into<SharedString>, size: f32, line: f32, ink: Hsla) -> Div {
    div()
        .text_size(theme::ui_text(size))
        .line_height(theme::ui_text(line))
        .text_color(ink)
        .child(text.into())
}

/// An address as it is typed. A long one goes to the next line after a dot or before its port.
fn address(url: &str, ink: Hsla) -> Div {
    let url = url.trim_end_matches('/');
    let url = url.strip_prefix("https://").unwrap_or(url);
    let (host, port) = url.split_at(url.find(':').unwrap_or(url.len()));
    div()
        .min_w_0()
        .flex()
        .flex_wrap()
        .font_family(theme::mono_font())
        .children(
            (host.split_inclusive('.').chain([port]))
                .filter(|piece| !piece.is_empty())
                .map(|piece| said(piece.to_string(), TEXT_2XS_H, 17., ink).max_w_full()),
        )
}

fn body(
    shares: &ProcessShares,
    process: &Process,
    label: &str,
    share: Option<&ProcessShareSummary>,
    bench: &WeakEntity<Workbench>,
    cx: &App,
) -> AnyElement {
    Card::new(shares, process, label, bench, cx).draw(share)
}

/// One process's card as it is drawn, beside its row or under the title bar's badge.
struct Card<'a> {
    process: &'a Process,
    label: &'a str,
    step: Option<&'a Step>,
    copied: Option<&'a str>,
    bench: &'a WeakEntity<Workbench>,
    t: Tokens,
    cx: &'a App,
}

impl<'a> Card<'a> {
    fn new(
        shares: &'a ProcessShares,
        process: &'a Process,
        label: &'a str,
        bench: &'a WeakEntity<Workbench>,
        cx: &'a App,
    ) -> Self {
        Self {
            process,
            label,
            step: shares.steps.get(process),
            copied: shares.copied.as_ref().map(|(text, _)| text.as_str()),
            bench,
            t: Tokens::get(cx).clone(),
            cx,
        }
    }

    fn id(&self, part: &str) -> SharedString {
        format!("share-{part}-{}", self.process.execution).into()
    }

    /// A click's handler doing `act` to this card's process.
    fn does(
        &self,
        act: impl Fn(&mut Workbench, &Process, &mut Context<Workbench>) + 'static,
    ) -> impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static {
        let (bench, process) = (self.bench.clone(), self.process.clone());
        move |_, window, cx| {
            cx.stop_propagation();
            let _ = bench.update(cx, |bench, cx| {
                act(bench, &process, cx);
                // The pressed button may be gone from the next frame, and Escape with it.
                let shares = &bench.process_shares;
                if let Some(focus) = shares.focus.as_ref().filter(|_| shares.is_open(&process)) {
                    window.focus(focus, cx);
                }
            });
        }
    }

    fn draw(&self, share: Option<&ProcessShareSummary>) -> AnyElement {
        let card = div()
            .flex()
            .flex_col()
            .text_size(theme::ui_text(TEXT_SM))
            .line_height(theme::ui_text(18.))
            .text_color(self.t.text_primary);
        let Some(share) =
            share.filter(|share| share.private_url.is_some() || share.public_url.is_some())
        else {
            return card
                .child(match self.step {
                    Some(Step::Blocked {
                        link,
                        blocker,
                        waiting,
                    }) => self.blocked(*link, blocker, waiting.is_some()),
                    Some(Step::Failed { link, error }) => self.failed(*link, error),
                    _ => self.waits(t!("Getting an address…")),
                })
                .into_any_element();
        };
        let public = match (self.step, &share.public_url) {
            (_, Some(_)) => self.live_box(share, None).mt(SPACE_3).into_any_element(),
            (
                Some(
                    Step::Confirming
                    | Step::Opening {
                        link: Link::Public, ..
                    },
                ),
                None,
            ) => self.confirm_box().into_any_element(),
            (
                Some(Step::Blocked {
                    link: Link::Public,
                    blocker,
                    waiting,
                }),
                None,
            ) => self
                .under_a_rule(self.blocked(Link::Public, blocker, waiting.is_some()))
                .into_any_element(),
            (
                Some(Step::Failed {
                    link: Link::Public,
                    error,
                }),
                None,
            ) => self
                .under_a_rule(self.failed(Link::Public, error))
                .into_any_element(),
            (_, None) => self.under_a_rule(self.public_row()).into_any_element(),
        };
        let both = share.private_url.is_some() && share.public_url.is_some();
        card.children(
            (share.private_url.as_deref()).map(|url| self.private(url, share.public_url.is_some())),
        )
        .children((share.host_blocked_hint.as_ref()).map(|hint| self.hint(hint)))
        .child(public)
        .child(
            said(
                match both {
                    true => t!("Both close when {label} stops.", label = self.label),
                    false => t!("Closes when {label} stops.", label = self.label),
                },
                TEXT_2XS_H,
                16.,
                self.t.text_tertiary,
            )
            .mt(SPACE_3),
        )
        .into_any_element()
    }

    fn waits(&self, doing: &'static str) -> Div {
        div()
            .flex()
            .items_center()
            .gap(px(9.))
            .text_color(self.t.text_secondary)
            .child(ui::sign_in::spinner("share-waits", self.cx))
            .child(doing)
    }

    /// The private link: its address, a code for a phone's camera, and the way to end it.
    fn private(&self, url: &str, public: bool) -> Div {
        let t = &self.t;
        let ending = matches!(self.step, Some(Step::Ending(Link::Private)));
        let stop = BaseButton::new(self.id("stop"))
            .accessibility_label(t!("Stop sharing"))
            .flex_none()
            .px(px(7.))
            .py(px(3.))
            .my(px(-3.))
            .mr(px(-7.))
            .rounded(radius_2())
            .text_size(theme::ui_text(TEXT_XS))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if ending {
                t.text_disabled
            } else {
                t.text_secondary
            })
            .when(!ending, |stop| {
                stop.cursor_pointer()
                    .hover(|stop| stop.bg(t.surface_active).text_color(t.text_primary))
                    .on_click(
                        self.does(|bench, process, cx| bench.end_link(process, Link::Private, cx)),
                    )
            })
            .child(match ending {
                true => t!("Stopping…"),
                false => t!("Stop sharing"),
            });
        let header = div()
            .flex()
            .items_center()
            .gap(SPACE_2)
            .child(
                ui::icon(Icon::Tailscale, 14.)
                    .flex_none()
                    .text_color(t.text_primary),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(match public {
                        true => t!("On your tailnet"),
                        false => t!("Only your tailnet can open it"),
                    }),
            )
            .child(stop);
        let opened = url.to_owned();
        let links = div()
            .flex_1()
            .min_w_0()
            .child(address(url, t.text_primary))
            .child(
                div()
                    .mt(px(9.))
                    .flex()
                    .gap(SPACE_1H)
                    .child(self.copy_link("copy-private", url))
                    .child(
                        Button::new(self.id("open"), t!("Open"), Variant::Ghost)
                            .icon(Icon::ExternalLink)
                            .solid(t.surface_active, t.surface_chosen)
                            .sized(26., 10., TEXT_XS)
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                cx.open_url(&opened);
                            }),
                    ),
            )
            .child(
                said(
                    t!("Scan it with a phone on your tailnet."),
                    TEXT_2XS_H,
                    16.,
                    t.text_tertiary,
                )
                .mt(SPACE_2),
            );
        div().child(header).child(
            div()
                .mt(SPACE_3)
                .flex()
                .items_center()
                .gap(SPACE_3H)
                .children(
                    QrCode::encode_text(url, QrCodeEcc::Medium)
                        .ok()
                        .map(|code| {
                            div()
                                .flex_none()
                                .size(px(QR_PLATE))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(8.))
                                .bg(white())
                                .child(ui::qr_picture(&code, QR_PLATE - 2. * QR_QUIET))
                        }),
                )
                .child(links),
        )
    }

    fn copy_link(&self, part: &str, url: &str) -> Button {
        let copied = self.copied == Some(url);
        let text = url.to_owned();
        Button::new(
            self.id(part),
            match copied {
                true => t!("Copied"),
                false => t!("Copy link"),
            },
            Variant::Ghost,
        )
        .icon(match copied {
            true => Icon::Check,
            false => Icon::Copy,
        })
        .solid(self.t.surface_active, self.t.surface_chosen)
        .sized(26., 10., TEXT_XS)
        .on_click(self.does(move |bench, _, cx| bench.copy_shared(text.clone(), cx)))
    }

    /// Something to paste elsewhere: one line of code with its copy button.
    fn well(&self, part: &str, code: &str, copy: &'static str) -> Div {
        let t = &self.t;
        let copied = self.copied == Some(code);
        let text = code.to_owned();
        div()
            .mt(SPACE_2H)
            .h(px(30.))
            .pl(px(9.))
            .pr(SPACE_1)
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .rounded(px(7.))
            .border(theme::border())
            .border_color(t.line)
            .bg(t.surface_sunken)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(theme::mono_font())
                    .text_size(theme::ui_text(TEXT_3XS_H))
                    .text_color(t.text_primary)
                    .child(code.to_owned()),
            )
            .child(
                IconButton::new(
                    self.id(part),
                    match copied {
                        true => Icon::Check,
                        false => Icon::Copy,
                    },
                    match copied {
                        true => t!("Copied"),
                        false => copy,
                    },
                )
                .compact()
                .on_click(self.does(move |bench, _, cx| bench.copy_shared(text.clone(), cx))),
            )
    }

    /// Why the page itself turned the visitor away, and the line that lets them in.
    fn hint(&self, hint: &HostBlockedHint) -> Div {
        let t = &self.t;
        div()
            .mt(SPACE_3H)
            .child(
                div()
                    .flex()
                    .gap(SPACE_2)
                    .child(
                        div()
                            .flex_none()
                            .h(theme::ui_text(17.))
                            .flex()
                            .items_center()
                            .child(ui::icon(Icon::Warning, 13.).text_color(t.warn)),
                    )
                    .child(
                        said(hint.summary.clone(), TEXT_XS, 17., t.text_secondary)
                            .flex_1()
                            .min_w_0(),
                    ),
            )
            .child(self.well("copy-fix", &hint.fix_snippet, t!("Copy the fix")))
    }

    fn under_a_rule(&self, below: Div) -> Div {
        div()
            .child(
                div()
                    .mt(SPACE_3H)
                    .mb(SPACE_3)
                    .h(px(1.))
                    .bg(self.t.border_strong.opacity(0.7 * self.t.border_strong.a)),
            )
            .child(below)
    }

    fn public_row(&self) -> Div {
        div()
            .flex()
            .items_center()
            .gap(SPACE_3)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(t!("Public link")),
                    )
                    .child(said(
                        t!("Anyone on the internet can open it"),
                        TEXT_XS,
                        17.,
                        self.t.text_secondary,
                    )),
            )
            .child(
                Button::new(self.id("publish"), t!("Make public…"), Variant::Outline)
                    .sized(26., 10., TEXT_XS)
                    .disabled(matches!(self.step, Some(Step::Ending(_))))
                    .on_click(self.does(|bench, process, cx| {
                        bench.share_step(process, Some(Step::Confirming), cx)
                    })),
            )
    }

    fn amber_box(&self, title: String, beside: Option<String>) -> Div {
        let t = &self.t;
        div()
            .mx(px(-4.))
            .px(SPACE_3)
            .py(px(11.))
            .rounded(radius_3())
            .border(theme::border())
            .border_color(washline(t))
            .bg(wash(t))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(ui::icon(Icon::Earth, 14.).flex_none().text_color(t.warn))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.warn)
                            .child(title),
                    )
                    .children(beside.map(|beside| {
                        ui::text(beside, TEXT_2XS_H, FontWeight::MEDIUM)
                            .flex_none()
                            .text_color(t.text_secondary)
                    })),
            )
    }

    /// Asks before anyone on the internet can open it, and waits there while the link opens.
    fn confirm_box(&self) -> Div {
        let t = &self.t;
        let opening = matches!(self.step, Some(Step::Opening { .. }));
        self.amber_box(t!("Put {label} on the internet?", label = self.label), None)
            .mt(SPACE_3)
            .child(
                said(
                    t!("Anyone with the link can open it. No sign-in."),
                    TEXT_XS,
                    17.,
                    t.text_secondary,
                )
                .mt(SPACE_1),
            )
            .child(match opening {
                true => self
                    .waits(t!("Getting an address…"))
                    .h(px(26.))
                    .mt(SPACE_2H),
                false => div()
                    .mt(SPACE_2H)
                    .flex()
                    .gap(SPACE_1H)
                    .child(
                        amber_button(self.id("publish-now"), t!("Make public"))
                            .bg(t.warn)
                            .text_color(t.surface)
                            .font_weight(FontWeight::SEMIBOLD)
                            .hover(|button| button.opacity(0.9))
                            .on_click(self.does(|bench, process, cx| {
                                bench.open_link(process, Link::Public, false, cx)
                            })),
                    )
                    .child(
                        Button::new(self.id("not-public"), t!("Cancel"), Variant::Outline)
                            .sized(26., 10., TEXT_XS)
                            .on_click(
                                self.does(|bench, process, cx| bench.share_step(process, None, cx)),
                            ),
                    ),
            })
    }

    /// The public link, under `named` when the card shows several.
    fn live_box(&self, share: &ProcessShareSummary, named: Option<&str>) -> Div {
        let t = &self.t;
        let url = share.public_url.as_deref().unwrap_or_default();
        let ending = matches!(self.step, Some(Step::Ending(_)));
        self.amber_box(
            named.unwrap_or(t!("Public on the internet")).to_owned(),
            share.public_started_at.map(crate::hosts::lasted),
        )
        .child(address(url, t.text_primary).mt(px(7.)))
        .child(
            div()
                .mt(SPACE_2H)
                .flex()
                .gap(SPACE_1H)
                .child(self.copy_link("copy-public", url))
                .child(
                    amber_button(
                        self.id("unpublish"),
                        match ending {
                            true => t!("Ending…"),
                            false => t!("End public link"),
                        },
                    )
                    .border(theme::border())
                    .border_color(washline(t))
                    .text_color(t.warn)
                    .font_weight(FontWeight::MEDIUM)
                    .map(|button| match ending {
                        true => button.opacity(0.5),
                        false => {
                            button
                                .hover(|button| button.border_color(t.warn))
                                .on_click(self.does(|bench, process, cx| {
                                    bench.end_link(process, Link::Public, cx)
                                }))
                        }
                    }),
                ),
        )
    }

    /// What Tailscale needs first, in the core's words, and the one thing that gets past it.
    fn blocked(&self, link: Link, blocker: &ShareBlocker, waiting: bool) -> Div {
        let primary = match (&blocker.kind, &blocker.action_url, &blocker.command) {
            (ShareBlockerKind::CertLogNotice, ..) => Some(
                Button::new(self.id("agree"), t!("Share"), Variant::Primary).on_click(
                    self.does(move |bench, process, cx| bench.open_link(process, link, true, cx)),
                ),
            ),
            (_, Some(url), _) => {
                let url = url.clone();
                Some(
                    Button::new(self.id("allow"), t!("Open Tailscale"), Variant::Primary)
                        .trail(ui::icon(Icon::ExternalLink, 12.).text_color(self.t.on_accent))
                        .on_click(self.does(move |bench, process, cx| {
                            cx.open_url(&url);
                            bench.wait_out(process, cx);
                        })),
                )
            }
            (_, _, Some(command)) => {
                let command = command.clone();
                Some(
                    Button::new(self.id("permit"), t!("Run in a terminal"), Variant::Primary)
                        .on_click(self.does(move |bench, process, cx| {
                            bench.run_for_share(&process.place, command.clone(), cx);
                            bench.wait_out(process, cx);
                        })),
                )
            }
            _ => None,
        };
        let awaited = match blocker.kind {
            ShareBlockerKind::HttpsDisabled => t!("Waiting for HTTPS to turn on…"),
            ShareBlockerKind::LinuxOperatorNeeded => t!("Waiting for permission…"),
            _ => t!("Waiting for approval…"),
        };
        self.stopped_at(&blocker.title, &blocker.detail)
            .children(
                (blocker.command.as_ref())
                    .map(|command| self.well("copy-command", command, t!("Copy command"))),
            )
            .child(match waiting {
                true => self
                    .waits(awaited)
                    .mt(SPACE_3)
                    .child(self.not_now().ml_auto()),
                false => self.ways_on(link, primary),
            })
    }

    fn failed(&self, link: Link, error: &str) -> Div {
        let title = match link {
            Link::Private => t!("Couldn't share {label}", label = self.label),
            Link::Public => t!("Couldn't make {label} public", label = self.label),
        };
        self.stopped_at(&title, error)
            .child(self.ways_on(link, None))
    }

    fn stopped_at(&self, title: &str, detail: &str) -> Div {
        div()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(
                        ui::icon(Icon::Tailscale, 14.)
                            .flex_none()
                            .text_color(self.t.text_primary),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title.to_owned()),
                    ),
            )
            .child(said(detail.to_owned(), TEXT_XS, 17., self.t.text_secondary).mt(SPACE_1))
    }

    /// `primary`, else trying `link` again, beside leaving it.
    fn ways_on(&self, link: Link, primary: Option<Button>) -> Div {
        div()
            .mt(SPACE_3)
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .child(primary.unwrap_or_else(|| {
                Button::new(self.id("again"), t!("Try again"), Variant::Outline)
                    .sized(28., 12., TEXT_XS)
                    .on_click(
                        self.does(move |bench, process, cx| {
                            bench.open_link(process, link, false, cx)
                        }),
                    )
            }))
            .child(self.not_now())
    }

    fn not_now(&self) -> Div {
        div().flex_none().child(
            Button::new(self.id("not-now"), t!("Not now"), Variant::Outline)
                .sized(28., 12., TEXT_XS)
                .on_click(self.does(|bench, process, cx| bench.share_step(process, None, cx))),
        )
    }
}

fn amber_button(id: SharedString, label: &'static str) -> BaseButton {
    BaseButton::new(id)
        .accessibility_label(label)
        .h(px(26.))
        .px(SPACE_2H)
        .flex()
        .items_center()
        .rounded(radius_2())
        .cursor_pointer()
        .whitespace_nowrap()
        .text_size(theme::ui_text(TEXT_XS))
        .child(label)
}
