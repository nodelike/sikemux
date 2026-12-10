//! Resumable Baton Handoffs UI: capture an agent's git snapshot + structured packet,
//! resume onto any account, model/provider, or linked host in one tap, and display
//! compact local + teammate batons in the agents rail.

use gpui_kit::component::button::{Button as KitButton, ButtonVariants};
use gpui_kit::component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Anchor, AnyElement, Context, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, WeakEntity,
};
use sikemux_calls::baton::{
    BatonPacket, BatonReason, CreateBatonParams, DeleteBatonParams, ListBatonsParams,
    ResumeBatonParams,
};
use sikemux_calls::call;
use sikemux_calls::hosts::Reach;
use sikemux_view::layout::{At, OpenTab, PaneKind};

use crate::core::Target;
use crate::icons::Icon;
use crate::reads::Read;
use crate::theme::{
    self, Tokens, SPACE_0, SPACE_1, SPACE_1H, SPACE_2, TEXT_2XS, TEXT_3XS, TEXT_XS,
};
use crate::toast;
use crate::ui::{self, Clicks};
use crate::workbench::Workbench;

#[derive(Clone, Debug, Default)]
pub struct ResumeTarget {
    pub label: String,
    pub provider: Option<String>,
    pub profile_id: Option<String>,
    pub model: Option<String>,
    pub host: Option<String>,
}

pub(crate) fn watch(target: &Target, folder: &str) {
    target.watch_folder::<call::ListBatons>(
        Read::Batons,
        ListBatonsParams {
            project: Some(folder.to_owned()),
        },
        folder.to_owned(),
    );
}

fn safe_account_label(provider_label: &str, name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.contains('@') {
        return provider_label.to_owned();
    }
    if trimmed.eq_ignore_ascii_case(provider_label) {
        provider_label.to_owned()
    } else {
        format!("{provider_label} ({trimmed})")
    }
}

fn connected_to_org(bench: &Workbench) -> bool {
    bench
        .feeds
        .at(&bench.place())
        .and_then(|feed| feed.sharing.as_ref())
        .is_some_and(|sharing| !sharing.orgs.is_empty())
}

/// Candidate targets (other accounts/providers and connected linked hosts) for 1-tap pickup.
pub(crate) fn resume_targets(bench: &Workbench, skip_profile: Option<&str>) -> Vec<ResumeTarget> {
    let mut targets = Vec::new();
    let mut seen_providers = std::collections::HashSet::new();
    for launcher in bench.launchers() {
        let provider = &launcher.provider;
        let provider_label = bench.agent_name(provider).to_owned();
        if let Some((_, profile_id)) = launcher.id.split_once(':') {
            if skip_profile == Some(profile_id) {
                continue;
            }
            let profile_name = bench
                .accounts
                .profile(profile_id)
                .map(|p| p.name.as_str())
                .unwrap_or("");
            let label = safe_account_label(&provider_label, profile_name);
            targets.push(ResumeTarget {
                label,
                provider: Some(provider.clone()),
                profile_id: Some(profile_id.to_owned()),
                model: None,
                host: None,
            });
            seen_providers.insert(provider.clone());
        } else if seen_providers.insert(provider.clone()) {
            targets.push(ResumeTarget {
                label: provider_label,
                provider: Some(provider.clone()),
                profile_id: None,
                model: None,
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
        targets.push(ResumeTarget {
            label: host.name.clone(),
            provider: None,
            profile_id: None,
            model: None,
            host: Some(host_id.clone()),
        });
    }
    targets
}

impl Workbench {
    pub fn batons_in_front(&self) -> &[BatonPacket] {
        self.feeds
            .at(&self.place())
            .map(|feed| feed.batons.as_slice())
            .unwrap_or(&[])
    }

    pub fn create_baton(
        &self,
        agent_id: &str,
        reason: BatonReason,
        share_with_team: bool,
        cx: &mut Context<Self>,
    ) {
        let asked = self
            .chat_target(agent_id)
            .request_typed::<call::CreateBaton>(CreateBatonParams {
                agent_id: agent_id.to_owned(),
                title: None,
                summary: None,
                next_steps: Vec::new(),
                reason: Some(reason),
                include_transcript: true,
                share_with_team,
            });
        cx.spawn(async move |bench, cx| {
            let outcome = asked.await;
            let _ = bench.update(cx, |bench, cx| match outcome {
                Ok(baton) => {
                    let note = if baton.shared {
                        t!(
                            "Baton saved for connected teammates: {title}",
                            title = baton.title
                        )
                    } else if baton.git.as_ref().is_some_and(|g| g.dirty) {
                        t!(
                            "Baton saved with uncommitted edits: {title}",
                            title = baton.title
                        )
                    } else {
                        t!("Baton saved: {title}", title = baton.title)
                    };
                    bench.notify(toast::success(note), cx);
                }
                Err(error) => {
                    bench.notify(toast::error(error), cx);
                }
            });
        })
        .detach();
    }

    pub fn create_and_resume_baton(
        &self,
        agent_id: &str,
        reason: BatonReason,
        target: ResumeTarget,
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
                bench.resume_baton(&created.id, target, cx);
            });
        })
        .detach();
    }

    pub fn resume_baton(&self, baton_id: &str, target: ResumeTarget, cx: &mut Context<Self>) {
        let project = self
            .project()
            .map(|p| p.path.to_string_lossy().into_owned());
        let label = target.label.clone();
        let asked = self
            .target()
            .request_typed::<call::ResumeBaton>(ResumeBatonParams {
                baton_id: baton_id.to_owned(),
                project,
                provider: target.provider,
                profile_id: target.profile_id,
                model: target.model,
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
                                "Baton picked up on {host}",
                                host = host_name.as_str()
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
                        let note = if !label.is_empty() {
                            t!("Picked up baton with {target}", target = label)
                        } else {
                            t!("Baton picked up in a fresh worktree").to_owned()
                        };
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

    pub fn delete_baton(&self, baton_id: &str, cx: &mut Context<Self>) {
        let asked = self
            .target()
            .request_typed::<call::DeleteBaton>(DeleteBatonParams {
                baton_id: baton_id.to_owned(),
            });
        cx.spawn(async move |bench, cx| {
            let outcome = asked.await;
            let _ = bench.update(cx, |bench, cx| match outcome {
                Ok(()) => bench.notify(toast::info(t!("Baton removed")), cx),
                Err(error) => bench.notify(toast::error(error), cx),
            });
        })
        .detach();
    }
}

/// Menu items for handing off an active agent's baton (used by chat header and quota banners).
pub(crate) fn handoff_menu(
    bench: &Workbench,
    agent_id: &str,
    reason: BatonReason,
    weak: WeakEntity<Workbench>,
    mut popup: PopupMenu,
) -> PopupMenu {
    let saved_profile = bench
        .saved_agent(agent_id)
        .and_then(|agent| agent.profile_id.as_deref());
    let targets = resume_targets(bench, saved_profile);
    let org_connected = connected_to_org(bench);

    {
        let (weak, agent_id) = (weak.clone(), agent_id.to_owned());
        popup = popup.item(
            PopupMenuItem::new(t!("Save baton snapshot"))
                .icon(Icon::HandOff)
                .on_click(move |_, _, cx| {
                    let _ = weak.update(cx, |bench, cx| {
                        bench.create_baton(&agent_id, reason, false, cx);
                    });
                }),
        );
    }

    if org_connected {
        let (weak, agent_id) = (weak.clone(), agent_id.to_owned());
        popup = popup.item(
            PopupMenuItem::new(t!("Save baton for connected teammates"))
                .icon(Icon::Users)
                .on_click(move |_, _, cx| {
                    let _ = weak.update(cx, |bench, cx| {
                        bench.create_baton(&agent_id, reason, true, cx);
                    });
                }),
        );
    }

    if !targets.is_empty() {
        popup = popup.separator();
        for target in targets {
            let (weak, agent_id, picked) = (weak.clone(), agent_id.to_owned(), target.clone());
            let icon = if target.host.is_some() {
                Icon::Server
            } else {
                Icon::Resume
            };
            let label = t!("Pick up on {target}", target = target.label.as_str());
            popup = popup.item(
                PopupMenuItem::new(label)
                    .icon(icon)
                    .on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |bench, cx| {
                            bench.create_and_resume_baton(&agent_id, reason, picked.clone(), cx);
                        });
                    }),
            );
        }
    }
    popup
}

/// Compact dropdown trigger in the chat pane header.
pub(crate) fn header_button(agent_id: &str, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let weak = cx.weak_entity();
    let agent = agent_id.to_owned();
    KitButton::new("agent-baton")
        .ghost()
        .compact()
        .w(px(24.))
        .h(px(24.))
        .tooltip(t!("Hand off baton"))
        .child(ui::icon(Icon::HandOff, 13.).text_color(t.text_secondary))
        .dropdown_menu_with_anchor(
            Anchor::TopRight,
            ui::menu(move |popup, _, cx| {
                let Some(bench) = weak.upgrade() else {
                    return popup;
                };
                handoff_menu(
                    bench.read(cx),
                    &agent,
                    BatonReason::Manual,
                    weak.clone(),
                    popup,
                )
            }),
        )
        .into_any_element()
}

/// Inline 1-tap baton handoff button shown on quota/rate-limit banners.
pub(crate) fn quota_banner_button(agent_id: &str, weak: &WeakEntity<Workbench>) -> AnyElement {
    let agent = agent_id.to_owned();
    let weak = weak.clone();
    let trigger = ui::Button::new(
        "chat-baton-handoff",
        t!("Hand off baton"),
        ui::Variant::Outline,
    );
    ui::menu_button(
        "chat-baton-handoff-menu",
        Anchor::BottomRight,
        trigger,
        move |popup, _, cx| {
            let Some(bench) = weak.upgrade() else {
                return popup;
            };
            handoff_menu(
                bench.read(cx),
                &agent,
                BatonReason::QuotaLimit,
                weak.clone(),
                popup,
            )
        },
    )
    .into_any_element()
}

fn short_age(created_at: u64) -> String {
    let now = sikemux_process::clock::epoch_ms();
    let secs = now.saturating_sub(created_at) / 1000;
    if secs < 60 {
        "now".to_owned()
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else if secs < 86_400 {
        format!("{}h", secs / 3600)
    } else {
        format!("{}d", secs / 86_400)
    }
}

/// Compact Baton rows rendered inside the agents rail's "Batons" group.
pub(crate) fn rail_rows(bench: &Workbench, cx: &mut Context<Workbench>) -> Vec<AnyElement> {
    let batons = bench.batons_in_front();
    if batons.is_empty() {
        return Vec::new();
    }
    let t = Tokens::get(cx).clone();
    let weak = cx.weak_entity();
    let targets = resume_targets(bench, None);

    batons
        .iter()
        .take(8)
        .map(|baton| {
            let id = baton.id.clone();
            let title = baton.title.clone();
            let is_teammate = baton.from_teammate.is_some();
            let from_label = match (&baton.from_teammate, &baton.source_agent_name) {
                (Some(teammate), _) => teammate
                    .name
                    .split_whitespace()
                    .next()
                    .unwrap_or("Teammate")
                    .to_owned(),
                (None, Some(agent)) => format!("@{agent}"),
                (None, None) => bench.agent_name(&baton.source_provider).to_owned(),
            };
            let mut meta_parts = vec![from_label];
            if let Some(git) = &baton.git {
                if let Some(branch) = &git.branch {
                    meta_parts.push(branch.clone());
                }
                if git.dirty {
                    meta_parts.push(format!("{} files", baton.touched_files.len().max(1)));
                }
            }
            meta_parts.push(short_age(baton.created_at));
            let meta = meta_parts.join(" · ");

            let icon_color = if is_teammate || baton.reason == BatonReason::QuotaLimit {
                t.accent
            } else {
                t.text_tertiary
            };

            let tip = if baton.summary.is_empty() {
                title.clone()
            } else {
                format!("{title}\n{}", baton.summary)
            };

            let (weak_quick, id_quick) = (weak.clone(), id.clone());
            let (weak_menu, id_menu, targets_menu) = (weak.clone(), id.clone(), targets.clone());

            let resume_menu = KitButton::new(SharedString::from(format!("baton-pick:{id}")))
                .ghost()
                .compact()
                .w(px(22.))
                .h(px(22.))
                .tooltip(t!("Pick up baton"))
                .child(ui::icon(Icon::Resume, 12.).text_color(t.text_secondary))
                .dropdown_menu_with_anchor(
                    Anchor::TopRight,
                    ui::menu(move |mut popup, _, _| {
                        {
                            let (weak, id) = (weak_menu.clone(), id_menu.clone());
                            popup = popup.item(
                                PopupMenuItem::new(t!("Pick up in fresh worktree"))
                                    .icon(Icon::Resume)
                                    .on_click(move |_, _, cx| {
                                        let _ = weak.update(cx, |bench, cx| {
                                            bench.resume_baton(&id, ResumeTarget::default(), cx);
                                        });
                                    }),
                            );
                        }
                        if !targets_menu.is_empty() {
                            popup = popup.separator();
                            for target in &targets_menu {
                                let (weak, id, picked) =
                                    (weak_menu.clone(), id_menu.clone(), target.clone());
                                let icon = if target.host.is_some() {
                                    Icon::Server
                                } else {
                                    Icon::Resume
                                };
                                let label =
                                    t!("Pick up on {target}", target = target.label.as_str());
                                popup = popup.item(PopupMenuItem::new(label).icon(icon).on_click(
                                    move |_, _, cx| {
                                        let _ = weak.update(cx, |bench, cx| {
                                            bench.resume_baton(&id, picked.clone(), cx);
                                        });
                                    },
                                ));
                            }
                        }
                        if !is_teammate {
                            let (weak, id) = (weak_menu.clone(), id_menu.clone());
                            popup = popup.separator().item(
                                PopupMenuItem::new(t!("Remove baton"))
                                    .icon(Icon::Trash)
                                    .on_click(move |_, _, cx| {
                                        let _ = weak.update(cx, |bench, cx| {
                                            bench.delete_baton(&id, cx);
                                        });
                                    }),
                            );
                        }
                        popup
                    }),
                );

            div()
                .id(SharedString::from(format!("baton-row:{id}")))
                .w_full()
                .px(SPACE_1H)
                .py(SPACE_1)
                .flex()
                .items_center()
                .gap(SPACE_2)
                .rounded(theme::radius_2())
                .hover(|row| row.bg(t.surface_hover))
                .child(
                    div()
                        .id(SharedString::from(format!("baton-open:{id}")))
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(SPACE_2)
                        .cursor_pointer()
                        .tooltip(ui::tooltip(tip))
                        .clicks(move |_, _, cx| {
                            let _ = weak_quick.update(cx, |bench, cx| {
                                bench.resume_baton(&id_quick, ResumeTarget::default(), cx);
                            });
                        })
                        .child(ui::icon(Icon::HandOff, 13.).text_color(icon_color))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(SPACE_0)
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(theme::ui_text(TEXT_XS))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.text_primary)
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(theme::ui_text(TEXT_3XS))
                                        .text_color(t.text_tertiary)
                                        .child(meta),
                                ),
                        ),
                )
                .when(baton.shared && !is_teammate, |row| {
                    row.child(
                        div()
                            .id(SharedString::from(format!("baton-shared:{id}")))
                            .flex_none()
                            .text_size(theme::ui_text(TEXT_2XS))
                            .text_color(t.text_tertiary)
                            .tooltip(ui::tooltip(t!("Visible to connected teammates")))
                            .child(ui::icon(Icon::Users, 11.).text_color(t.text_tertiary)),
                    )
                })
                .child(resume_menu)
                .into_any_element()
        })
        .collect()
}
