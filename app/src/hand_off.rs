//! Handing an agent's work to another account, agent or linked host, from its menu or from the
//! banner over a chat whose account has run out.

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::{Anchor, AnyElement, App, Context, IntoElement, WeakEntity};
use sikemux_calls::baton::{BatonReason, CreateBatonParams, ResumeBatonParams};
use sikemux_calls::call;
use sikemux_calls::hosts::Reach;
use sikemux_view::layout::{At, OpenTab, PaneKind};

use crate::icons::Icon;
use crate::theme;
use crate::toast;
use crate::ui;
use crate::workbench::Workbench;

/// Who can carry an agent's work on: an account, an agent or a linked host.
#[derive(Clone)]
struct Taker {
    label: String,
    provider: Option<String>,
    profile_id: Option<String>,
    host: Option<String>,
}

/// The other accounts, agents and linked hosts that can carry the work on.
fn takers(bench: &Workbench, skip_profile: Option<&str>) -> Vec<Taker> {
    let mut targets = Vec::new();
    let mut seen_providers = std::collections::HashSet::new();
    for launcher in bench.launchers() {
        let provider = &launcher.provider;
        let provider_label = bench.agent_name(provider).to_owned();
        if let Some((_, profile_id)) = launcher.id.split_once(':') {
            if skip_profile == Some(profile_id) {
                continue;
            }
            let label = (bench.accounts.profile(profile_id))
                .map(|profile| crate::accounts::label(bench, profile))
                .filter(|who| *who != provider_label)
                .map_or_else(
                    || provider_label.clone(),
                    |who| format!("{provider_label} ({who})"),
                );
            targets.push(Taker {
                label,
                provider: Some(provider.clone()),
                profile_id: Some(profile_id.to_owned()),
                host: None,
            });
            seen_providers.insert(provider.clone());
        } else if seen_providers.insert(provider.clone()) {
            targets.push(Taker {
                label: provider_label,
                provider: Some(provider.clone()),
                profile_id: None,
                host: None,
            });
        }
        if targets.len() >= 6 {
            break;
        }
    }
    for host in &bench.reads.hosts {
        let Some(host_id) = host.id.as_ref() else {
            continue;
        };
        if host.reach != Reach::Connected {
            continue;
        }
        targets.push(Taker {
            label: host.name.clone(),
            provider: None,
            profile_id: None,
            host: Some(host_id.clone()),
        });
    }
    if let Some(project) = bench.project() {
        targets.retain(|target| bench.may_run_on(&project.id, target.host.as_deref()));
    }
    targets
}

impl Workbench {
    /// Saves where the agent `agent_id` got to, its Git state included, and starts `target` on it
    /// in a fresh worktree.
    fn hand_off_agent(
        &self,
        agent_id: &str,
        reason: BatonReason,
        target: Taker,
        cx: &mut Context<Self>,
    ) {
        let chat_target = self.chat_target(agent_id);
        let create_ask = chat_target.request_typed::<call::CreateBaton>(CreateBatonParams {
            agent_id: agent_id.to_owned(),
            title: None,
            summary: None,
            next_steps: Vec::new(),
            reason: Some(reason),
            include_transcript: true,
            share_with_team: false,
        });
        cx.spawn(async move |bench, cx| {
            let created = match create_ask.await {
                Ok(baton) => baton,
                Err(error) => {
                    let _ = bench.update(cx, |bench, cx| {
                        bench.notify(toast::error(error), cx);
                    });
                    return;
                }
            };
            let _ = bench.update(cx, |bench, cx| {
                bench.pick_up(&created.id, target, cx);
            });
        })
        .detach();
    }

    fn pick_up(&self, saved: &str, target: Taker, cx: &mut Context<Self>) {
        let project = self
            .project()
            .map(|p| p.path.to_string_lossy().into_owned());
        let held = self.project().map(|project| project.id.clone());
        if let Some(held) = held.filter(|held| !self.may_run_on(held, target.host.as_deref())) {
            return self.say_kept(&self.place(), &held, cx);
        }
        let label = target.label.clone();
        let asked = self
            .target()
            .request_typed::<call::ResumeBaton>(ResumeBatonParams {
                baton_id: saved.to_owned(),
                project,
                provider: target.provider,
                profile_id: target.profile_id,
                model: None,
                effort: None,
                permission_mode: None,
                read_only: None,
                model_provider: None,
                host: target.host,
                fresh_worktree: true,
                prompt: None,
                auto_start: true,
            });
        cx.spawn(async move |bench, cx| {
            let outcome = asked.await;
            let _ = bench.update(cx, |bench, cx| match outcome {
                Ok(resumed) => {
                    if let Some(host_name) = &resumed.host_name {
                        bench.notify(
                            toast::success(t!(
                                "Handed off to {target}",
                                target = host_name.as_str()
                            )),
                            cx,
                        );
                    } else {
                        if !resumed.project.is_empty() {
                            bench.open_in_front(OpenTab::new(
                                At::project(&resumed.project),
                                PaneKind::Agent,
                                &resumed.agent_id,
                            ));
                        }
                        let note = t!("Handed off to {target}", target = label);
                        bench.notify(toast::success(note), cx);
                    }
                }
                Err(error) => {
                    bench.notify(toast::error(error), cx);
                }
            });
        })
        .detach();
    }
}

/// Who the agent `agent_id` can hand its work to, one row each.
pub(crate) fn menu(
    bench: &Workbench,
    agent_id: &str,
    reason: BatonReason,
    weak: WeakEntity<Workbench>,
    popup: PopupMenu,
    cx: &App,
) -> PopupMenu {
    let own = (bench.saved_agent(agent_id)).and_then(|agent| agent.profile_id.as_deref());
    let takers = takers(bench, own);
    if takers.is_empty() {
        let none = t!("No other account or host can take it");
        return popup.item(PopupMenuItem::new(none).disabled(true));
    }
    takers.into_iter().fold(popup, |popup, taker| {
        let (weak, agent_id) = (weak.clone(), agent_id.to_owned());
        let row = ui::MenuRow::new(taker.label.clone());
        let row = match taker.provider.clone() {
            Some(provider) => {
                let tint = theme::brand(&provider, cx);
                row.mark(move || ui::mark_tinted(&provider, 14., tint))
            }
            None => row.icon(Icon::Server),
        };
        popup.item(row.item(cx).on_click(move |_, _, cx| {
            let _ = weak.update(cx, |bench, cx| {
                bench.hand_off_agent(&agent_id, reason, taker.clone(), cx);
            });
        }))
    })
}

/// The banner's button for a chat whose account has run out.
pub(crate) fn banner_button(agent_id: &str, weak: &WeakEntity<Workbench>) -> AnyElement {
    let (agent, weak) = (agent_id.to_owned(), weak.clone());
    ui::menu_button(
        "chat-hand-off-menu",
        Anchor::BottomRight,
        ui::Button::new("chat-hand-off", t!("Hand off"), ui::Variant::Outline),
        move |popup, _, cx| match weak.upgrade() {
            Some(bench) => menu(
                bench.read(cx),
                &agent,
                BatonReason::QuotaLimit,
                weak.clone(),
                popup,
                cx,
            ),
            None => popup,
        },
    )
    .into_any_element()
}
