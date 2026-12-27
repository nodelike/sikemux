//! What an agent row stands for, in a card beside it once the pointer rests on the row:
//! its project, its worktree's branch and folder, and that branch's pull requests. A closed
//! chat in Recent whose triggers wait for it shows them in the same card.

use crate::ui::Clicks;
use sikemux_calls::call;
use sikemux_calls::codehost::PullsParams;
use std::time::Duration;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    anchored, canvas, deferred, div, point, px, Anchor, AnchoredPositionMode, AnyElement, Context,
    Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, Pixels, Point,
    SharedString, StatefulInteractiveElement, Styled, Task,
};
use sikemux_calls::triggers::TriggerParams;
use sikemux_plugin_api::codehost::PullList;
use sikemux_view::device::RecentInfo;
use sikemux_view::workspace::WorkspaceAgent;

use crate::agents::rows::AgentRow;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::theme::{Tokens, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, TEXT_2XS, TEXT_SM, TEXT_XS};
use crate::ui;
use crate::workbench::Workbench;

const OPEN_AFTER: Duration = Duration::from_millis(450);
const CLOSE_AFTER: Duration = Duration::from_millis(140);

#[derive(Default)]
pub struct Card {
    /// The agent whose card shows.
    agent: Option<String>,
    /// Where its row sat when the card first drew; the card closes once the row moves.
    row_at: Option<Point<Pixels>>,
    /// The list scrolled, so rows sliding under a still pointer open no card until it moves.
    held: bool,
    timer: Option<Task<()>>,
    pulls: Vec<CardPull>,
}

struct CardPull {
    number: u64,
    title: SharedString,
    url: String,
}

impl Workbench {
    /// The pointer came onto an agent's row, or left it: its card opens after a rest, at
    /// once when another card already shows, and closes a moment after the pointer leaves.
    pub fn rest_on_agent(&mut self, agent: &str, inside: bool, cx: &mut Context<Self>) {
        if !inside {
            return self.leave_card(cx);
        }
        if self.agent_card.held {
            return;
        }
        if self.agent_card.agent.as_deref() == Some(agent) {
            self.agent_card.timer = None;
            return;
        }
        let wait = if self.agent_card.agent.is_some() {
            Duration::ZERO
        } else {
            OPEN_AFTER
        };
        let agent = agent.to_owned();
        self.agent_card.timer = Some(cx.spawn(async move |bench, cx| {
            cx.background_executor().timer(wait).await;
            bench
                .update(cx, |bench, cx| bench.open_card(agent, cx))
                .ok();
        }));
    }

    /// The pointer is on the card itself, which keeps it open.
    fn stay_on_card(&mut self) {
        self.agent_card.timer = None;
    }

    fn leave_card(&mut self, cx: &mut Context<Self>) {
        self.agent_card.timer = Some(cx.spawn(async move |bench, cx| {
            cx.background_executor().timer(CLOSE_AFTER).await;
            bench.update(cx, |bench, cx| bench.close_card(cx)).ok();
        }));
    }

    pub fn close_card(&mut self, cx: &mut Context<Self>) {
        let shown = self.agent_card.agent.is_some();
        let held = self.agent_card.held;
        self.agent_card = Card {
            held,
            ..Card::default()
        };
        if shown {
            self.parts.redraw(&self.parts.agents, cx);
        }
    }

    /// The agents list scrolled: any card closes, and none opens until the pointer moves.
    pub fn hold_card(&mut self, cx: &mut Context<Self>) {
        self.agent_card.held = true;
        if self.agent_card.agent.is_some() || self.agent_card.timer.is_some() {
            self.close_card(cx);
        }
    }

    /// The pointer moved on an agent's row after a scroll held cards shut: its card opens
    /// once the pointer rests there.
    pub fn move_on_agent(&mut self, agent: &str, cx: &mut Context<Self>) {
        if self.agent_card.held {
            self.agent_card.held = false;
            self.rest_on_agent(agent, true, cx);
        }
    }

    fn open_card(&mut self, agent: String, cx: &mut Context<Self>) {
        self.agent_card = Card {
            agent: Some(agent.clone()),
            ..Card::default()
        };
        self.parts.redraw(&self.parts.agents, cx);
        let Some(row) = self.agent_by_id(&agent) else {
            return;
        };
        let Some((folder, branch)) = known(self, &row).and_then(|known| {
            let worktree = known.worktree.as_ref()?;
            let folder = worktree.path.to_str()?.to_owned();
            Some((folder, worktree.branch.clone()))
        }) else {
            return;
        };
        let asked = crate::core::Target::new(&self.asks, row.place)
            .request_typed::<call::CodeHostPulls>(PullsParams {
                project: folder,
                state: Some("all".to_owned()),
            });
        cx.spawn(async move |bench, cx| {
            let Some(list) = asked
                .await
                .ok()
                .and_then(|answer| answer.read::<PullList>().ok())
            else {
                return;
            };
            let pulls = (list.pulls.into_iter())
                .filter(|listed| listed.own_branch && listed.pull.head.as_ref() == Some(&branch))
                .map(|listed| CardPull {
                    number: listed.pull.number,
                    title: listed.pull.title.into(),
                    url: listed.pull.url,
                })
                .collect();
            bench
                .update(cx, |bench, cx| {
                    if bench.agent_card.agent.as_deref() == Some(agent.as_str()) {
                        bench.agent_card.pulls = pulls;
                        bench.parts.redraw(&bench.parts.agents, cx);
                    }
                })
                .ok();
        })
        .detach();
    }
}

fn known<'a>(bench: &'a Workbench, row: &AgentRow) -> Option<&'a WorkspaceAgent> {
    (bench.view_at(&row.place)?.workspace.agents.iter()).find(|agent| agent.id == row.id)
}

/// Laid over the row whose card shows: closes the card once the row moves on screen, as it
/// does when its list scrolls, its rail slides or the window resizes, so the card never
/// rides along with it.
pub fn follow_row(bench: Entity<Workbench>) -> impl IntoElement {
    canvas(
        move |bounds, _, cx| {
            let origin = bounds.origin;
            let at = bench.read(cx).agent_card.row_at;
            let moved = at.is_some_and(|at| {
                (at.x - origin.x).abs() > px(0.5) || (at.y - origin.y).abs() > px(0.5)
            });
            if at.is_none() || moved {
                cx.defer(move |cx| {
                    bench.update(cx, |bench, cx| match moved {
                        true => bench.close_card(cx),
                        false => bench.agent_card.row_at = Some(origin),
                    })
                });
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

/// The card for `agent` when it is the one showing, placed beside its row, toward the
/// middle of the window.
pub fn view(
    bench: &Workbench,
    agent: &AgentRow,
    project: Option<&str>,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    if bench.agent_card.agent.as_deref() != Some(agent.id.as_str()) {
        return None;
    }
    let t = Tokens::get(cx).clone();
    let worktree = known(bench, agent).and_then(|known| known.worktree.clone());
    let branch = worktree.as_ref().map(|worktree| worktree.branch.clone());
    let folder = worktree
        .as_ref()
        .and_then(|worktree| worktree.path.to_str())
        .map(|path| crate::ui::path::tilde(path, bench.home_at(&agent.place).as_deref()));
    let host = match &agent.place {
        Place::Account(key) => Some(bench.host_name(key)),
        Place::This => None,
    };
    let who: Vec<String> = agent
        .handle()
        .iter()
        .map(|name| format!("@{name}"))
        .chain(Some(bench.agent_name(&agent.provider).to_owned()))
        .collect();
    let fact = |icon: Option<Icon>, body: AnyElement| {
        div()
            .flex()
            .items_center()
            .gap(SPACE_2)
            .min_w_0()
            .child(
                div()
                    .w(px(16.))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .children(icon.map(|icon| ui::icon(icon, 13.).text_color(t.text_tertiary))),
            )
            .child(div().min_w_0().truncate().child(body))
    };
    let mut facts: Vec<AnyElement> = Vec::new();
    if let Some(turn) = agent.turn.as_ref() {
        let now = ui::time::now_ms();
        let maker = crate::turn_line::maker(&agent.provider, cx);
        let said = crate::turn_line::said(turn, &maker, now);
        let timed = crate::turn_line::short(turn, now).is_some();
        let brief = (crate::turn_line::brief(turn, now).filter(|_| timed)).map(|brief| {
            div()
                .text_color(crate::turn_line::tint(turn.state, cx).unwrap_or(t.text_secondary))
                .child(brief)
        });
        let line = said.map(|said| {
            crate::turn_line::words(
                &said,
                SharedString::from(format!("card-turn:{}", agent.id)),
                TEXT_2XS,
                2,
                false,
                None,
                cx,
            )
        });
        if brief.is_some() || line.is_some() {
            facts.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .min_w_0()
                    .children(brief)
                    .children(line)
                    .into_any_element(),
            );
        }
    }
    let running: Vec<String> = [
        match agent.subagents {
            0 => None,
            1 => Some(t!("1 subagent running").to_owned()),
            count => Some(t!("{count} subagents running", count = count)),
        },
        match agent.tasks {
            0 => None,
            1 => Some(t!("1 command running").to_owned()),
            count => Some(t!("{count} commands running", count = count)),
        },
    ]
    .into_iter()
    .flatten()
    .collect();
    if !running.is_empty() {
        facts.push(
            fact(Some(Icon::Command), running.join(" · ").into_any_element()).into_any_element(),
        );
    }
    if let Some(at) = agent.next_trigger {
        facts.push(
            fact(
                Some(Icon::Timer),
                t!("A trigger wakes it in {time}", time = ui::time::until(at)).into_any_element(),
            )
            .into_any_element(),
        );
    }
    if let Some(project) = project {
        facts.push(
            fact(Some(Icon::Folder), project.to_owned().into_any_element()).into_any_element(),
        );
    }
    if let Some(branch) = branch {
        let reviewed = agent.id.clone();
        facts.push(
            fact(
                Some(Icon::Git),
                ui::mono(branch, TEXT_2XS, cx)
                    .id("card-branch")
                    .text_color(t.text_primary)
                    .hover(|link| link.underline())
                    .tooltip(ui::tooltip(t!("Review its work")))
                    .clicks(cx.listener(move |bench, _, _, cx| {
                        bench.close_card(cx);
                        crate::agents::review::open(bench, &reviewed, cx);
                    }))
                    .into_any_element(),
            )
            .into_any_element(),
        );
    }
    if let Some(host) = host {
        facts.push(
            fact(
                Some(crate::hosts::host_icon(bench.host_kind_at(&agent.place))),
                host.into_any_element(),
            )
            .into_any_element(),
        );
    }
    if let Some(folder) = folder {
        facts.push(
            fact(
                None,
                ui::mono(folder, TEXT_2XS, cx)
                    .text_color(t.text_tertiary)
                    .into_any_element(),
            )
            .into_any_element(),
        );
    }
    if !bench.agent_card.pulls.is_empty() {
        let pulls = div()
            .flex()
            .gap(SPACE_2)
            .children(bench.agent_card.pulls.iter().map(|pull| {
                let (agent, url) = (agent.id.clone(), pull.url.clone());
                ui::mono(format!("#{}", pull.number), TEXT_2XS, cx)
                    .id(SharedString::from(format!("card-pull-{}", pull.number)))
                    .text_color(t.text_primary)
                    .hover(|link| link.underline())
                    .tooltip(ui::tooltip(pull.title.clone()))
                    .clicks(cx.listener(move |bench, _, _, cx| {
                        bench.open_on_desk(&agent, &url, cx);
                        bench.close_card(cx);
                    }))
            }));
        facts.push(fact(Some(Icon::PullRequest), pulls.into_any_element()).into_any_element());
    }
    let header = header(
        agent.mark(22., cx),
        agent.title.clone(),
        who.join(" · "),
        &t,
    );
    Some(frame(agent.id.clone(), header, facts, &t, cx))
}

/// What names a closed chat's card, beside the agents' own.
pub fn paused_key(recent: &str) -> String {
    format!("recent:{recent}")
}

/// The card for the closed chat `recent` when it is the one showing: the triggers paused until
/// it is taken up again, each with a button that removes it for good.
pub fn paused(
    bench: &Workbench,
    recent: &RecentInfo,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let key = paused_key(&recent.id);
    if recent.triggers.is_empty() || bench.agent_card.agent.as_deref() != Some(key.as_str()) {
        return None;
    }
    let t = Tokens::get(cx).clone();
    let count = recent.triggers.len();
    let header = header(
        ui::mark(&recent.provider, 20., cx).into_any_element(),
        recent.title.clone(),
        match count {
            1 => t!("1 trigger paused until it is opened again").to_owned(),
            count => t!(
                "{count} triggers paused until it is opened again",
                count = count
            ),
        },
        &t,
    );
    let rows = recent
        .triggers
        .iter()
        .map(|trigger| {
            let id = trigger.id;
            crate::chat::live::trigger_row(
                trigger,
                &t,
                cx.listener(move |bench, _, _, _| {
                    bench
                        .target()
                        .call_typed::<call::RemoveTrigger>(TriggerParams { trigger: id });
                }),
            )
        })
        .collect();
    Some(frame(key, header, rows, &t, cx))
}

/// A card's top line: its mark, its title and a line under the title.
fn header(mark: AnyElement, title: String, under: String, t: &Tokens) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(SPACE_2H)
        .min_w_0()
        .child(mark)
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_size(crate::theme::ui_text(TEXT_SM))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(title),
                )
                .child(div().truncate().text_color(t.text_tertiary).child(under)),
        )
        .into_any_element()
}

/// The card named `key`: `header`, then `facts` under a hairline, beside its row.
fn frame(
    key: String,
    header: AnyElement,
    facts: Vec<AnyElement>,
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let card = div()
        .id("agent-card")
        .occlude()
        .w(px(300.))
        .pt(SPACE_2H)
        .px(SPACE_3)
        .pb(SPACE_3)
        .flex()
        .flex_col()
        .gap(SPACE_2H)
        .bg(t.surface_overlay)
        .backdrop_blur(px(20.))
        .border(crate::theme::border())
        .border_color(t.border)
        .rounded(crate::theme::radius_3())
        .shadow(t.shadow_float())
        .text_size(crate::theme::ui_text(TEXT_XS))
        .text_color(t.text_secondary)
        .on_hover(cx.listener(move |bench, inside: &bool, _, cx| {
            if *inside {
                bench.stay_on_card();
            } else {
                bench.rest_on_agent(&key, false, cx);
            }
        }))
        .child(header)
        .when(!facts.is_empty(), |card| {
            card.child(
                div()
                    .pt(SPACE_2H)
                    .border_t(crate::theme::border())
                    .border_color(t.border)
                    .flex()
                    .flex_col()
                    .gap(SPACE_1H)
                    .children(facts),
            )
        });
    deferred(
        anchored()
            .position_mode(AnchoredPositionMode::Local)
            .position(point(px(-8.), px(-6.)))
            .anchor(Anchor::TopRight)
            .snap_to_window()
            .child(card),
    )
    .with_priority(1)
    .into_any_element()
}
