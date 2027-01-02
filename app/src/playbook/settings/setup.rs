use std::path::PathBuf;

use gpui_kit::base::Button as BaseButton;
use gpui_kit::{
    div, px, AnyElement, App, Context, Entity, InteractiveElement, IntoElement, ParentElement,
    Styled,
};
use sikemux_calls::call;
use sikemux_calls::setup::{Outcome, SetupParams, SetupRun, SetupState, SetupStep, StepKind};
use sikemux_tasks::config::{ConfigError, ConfigLoad, WorktreeHook};

use super::layout::{match_row, setting_row, value_pill, value_row};
use crate::icons::Icon;
use crate::playbook::PlaybookTab;
use crate::theme::{self, Tokens, SPACE_1, SPACE_1H, SPACE_2, TEXT_2XS_H, TEXT_XS};
use crate::to_agent::Recipient;
use crate::toast;
use crate::ui::{self, Button, Clicks, Variant};
use crate::workbench::Workbench;

const EXAMPLE_PORT: u16 = 21040;

impl Workbench {
    pub(in crate::playbook) fn reload_setup(&self, folder: &str, cx: &mut Context<Self>) {
        let asked = self
            .target()
            .request_typed::<call::SetupState>(SetupParams {
                project: folder.to_owned(),
            });
        let folder = folder.to_owned();
        cx.spawn(async move |bench, cx| {
            let Ok(setup) = asked.await else {
                return;
            };
            let _ = bench.update(cx, |bench, cx| {
                if let Some(settings) = bench.settings_of(&folder) {
                    settings.setup = Some(setup);
                }
                bench.parts.redraw_stage(cx);
            });
        })
        .detach();
    }

    fn check_setup(&mut self, folder: &str, cx: &mut Context<Self>) {
        if let Some(setup) = self
            .settings_of(folder)
            .and_then(|settings| settings.setup.as_mut())
        {
            setup.checking = true;
        }
        self.parts.redraw_stage(cx);
        let asked = self
            .target()
            .request_typed::<call::SetupCheck>(SetupParams {
                project: folder.to_owned(),
            });
        let folder = folder.to_owned();
        cx.spawn(async move |bench, cx| {
            let ran = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                if let Err(error) = &ran {
                    bench.notify(
                        toast::error(t!("The setup was not checked: {error}", error = error)),
                        cx,
                    );
                }
                bench.reload_setup(&folder, cx);
            });
        })
        .detach();
    }

    fn setup_agent(
        &mut self,
        prompt: String,
        window: &mut gpui_kit::Window,
        cx: &mut Context<Self>,
    ) {
        let to = crate::to_agent::choices(self)
            .into_iter()
            .map(|choice| choice.to)
            .find(|to| matches!(to, Recipient::NewChat { .. }));
        if let Some(to) = to {
            crate::to_agent::send(self, to, async move { Some(prompt) }, window, cx);
        }
    }
}

pub(super) fn checkouts_setup_group(
    settings: &PlaybookTab,
    folder: &str,
    query: &str,
    narrow: bool,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Option<(Option<AnyElement>, Vec<AnyElement>)> {
    let t = Tokens::get(cx).clone();
    let mut rows: Vec<AnyElement> = Vec::new();

    let json_path = settings.config.as_ref().and_then(|c| match &c.load {
        ConfigLoad::Valid { path, .. } | ConfigLoad::Invalid { path, .. } => {
            Some(PathBuf::from(path))
        }
        ConfigLoad::Absent { .. } => None,
    });
    let header_action = json_path.map(|path| {
        let this_open = this.clone();
        BaseButton::new("home-set-open-json")
            .h(px(22.))
            .px(px(6.))
            .mx(px(-6.))
            .rounded(theme::radius_2())
            .flex()
            .items_center()
            .gap(SPACE_1)
            .text_size(theme::ui_text(TEXT_XS))
            .text_color(t.text_tertiary)
            .hover({
                let hover = t.surface_hover;
                let ink = t.text_primary;
                move |s| s.bg(hover).text_color(ink)
            })
            .on_click(move |_, _, cx| {
                let path = path.clone();
                this_open.update(cx, |bench, cx| bench.open_file(&path, cx));
            })
            .child("sikemux.json")
            .child(ui::icon(Icon::ExternalLink, 11.))
            .into_any_element()
    });

    if let Some(cfg) = &settings.config {
        match &cfg.load {
            ConfigLoad::Invalid { errors, .. }
                if match_row(query, "sikemux.json mistakes invalid errors") =>
            {
                let msg = match errors.len() {
                    1 => t!("1 problem; Sikemux ignores the file until it is fixed.").to_owned(),
                    count => t!(
                        "{count} problems; Sikemux ignores the file until they are fixed.",
                        count = count
                    ),
                };
                rows.push(setting_row(
                    "sikemux.json",
                    Some(msg.into()),
                    true,
                    narrow,
                    div()
                        .text_size(theme::ui_text(TEXT_XS))
                        .text_color(t.danger)
                        .child(t!("Has mistakes"))
                        .into_any_element(),
                    cx,
                ));
                for err in errors.iter().take(4) {
                    rows.push(config_error_row(err, cx));
                }
            }
            _ => {}
        }
    }

    match &settings.setup {
        None => {
            if match_row(query, "setup checkouts reading") {
                rows.push(
                    div()
                        .px(px(10.))
                        .py(px(7.))
                        .text_size(theme::ui_text(TEXT_XS))
                        .text_color(t.text_tertiary)
                        .child(t!("Reading the project's setup…"))
                        .into_any_element(),
                );
            }
        }
        Some(setup) => {
            let config = setup.config.as_ref();
            let worktree = config.and_then(|c| c.worktree.as_ref());
            let created = worktree.map_or(&[][..], |w| &w.on_create[..]);
            let removed = worktree.map_or(&[][..], |w| &w.on_remove[..]);

            if match_row(query, "new checkouts steps hooks") {
                let summary = if created.is_empty() {
                    t!("None").to_owned()
                } else {
                    summarize_hooks(created)
                };
                rows.push(value_row(
                    t!("New checkouts"),
                    None,
                    narrow,
                    value_pill(summary, !created.is_empty(), cx).into_any_element(),
                    cx,
                ));
            }

            if !removed.is_empty() && match_row(query, "when removed checkout hooks") {
                rows.push(value_row(
                    t!("When removed"),
                    None,
                    narrow,
                    value_pill(summarize_hooks(removed), true, cx).into_any_element(),
                    cx,
                ));
            }

            if match_row(query, "setup verify fresh checkout") {
                rows.push(setup_status_row(setup, folder, narrow, this, cx));
                if let Some(failed) = setup
                    .last
                    .as_ref()
                    .filter(|_| !setup.stale)
                    .and_then(|last| last.steps.iter().find(|s| s.outcome == Outcome::Failed))
                {
                    rows.push(failed_step_row(failed, cx));
                }
            }

            if let Some(config) = config {
                let ports = config.port_names();
                if !ports.is_empty() && match_row(query, "ports checkout") {
                    let summary = ports
                        .iter()
                        .take(3)
                        .map(|(name, port)| format!("{name} :{port}"))
                        .collect::<Vec<_>>()
                        .join(" · ");
                    let hint = t!(
                        "Each checkout gets 10 ports (e.g. {p}–{end})",
                        p = EXAMPLE_PORT,
                        end = EXAMPLE_PORT + 9
                    );
                    rows.push(value_row(
                        t!("Ports"),
                        Some(hint.into()),
                        narrow,
                        value_pill(summary, true, cx).into_any_element(),
                        cx,
                    ));
                }

                if let Some(heavy) = config.heavy.as_ref().filter(|h| !h.is_empty()) {
                    if match_row(query, "heavy commands one at a time") {
                        let summary = heavy
                            .iter()
                            .map(|c| c.command.as_str())
                            .collect::<Vec<_>>()
                            .join(" · ");
                        rows.push(value_row(
                            t!("Heavy commands"),
                            Some(t!("One at a time across checkouts").into()),
                            narrow,
                            value_pill(summary, true, cx).into_any_element(),
                            cx,
                        ));
                    }
                }

                if !config.resources.is_empty() && match_row(query, "one at a time resources") {
                    let summary = config
                        .resources
                        .iter()
                        .map(|r| r.label.as_str())
                        .collect::<Vec<_>>()
                        .join(" · ");
                    rows.push(value_row(
                        t!("One at a time"),
                        None,
                        narrow,
                        value_pill(summary, false, cx).into_any_element(),
                        cx,
                    ));
                }
            }
        }
    }

    (!rows.is_empty()).then_some((header_action, rows))
}

fn setup_status_row(
    setup: &SetupState,
    folder: &str,
    narrow: bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let Some(last) = &setup.last else {
        let (starting, folder_str) = (this.clone(), folder.to_owned());
        let btn = Button::new("home-setup-start", t!("Set up"), Variant::Outline)
            .icon(Icon::Sparkle)
            .sized(24., 9., TEXT_XS)
            .on_click(move |_, window, cx| {
                let prompt =
                    format!("Load the project-setup skill and set up the project in {folder_str}.");
                starting.update(cx, |bench, cx| bench.setup_agent(prompt, window, cx));
            });
        return setting_row(
            t!("Setup"),
            Some(t!("Not verified on a fresh checkout yet").into()),
            false,
            narrow,
            btn.into_any_element(),
            cx,
        );
    };

    let failed = last.steps.iter().find(|s| s.outcome == Outcome::Failed);
    let ago = ui::time::ago(last.at);
    let (status_color, status_text) = if setup.checking {
        (t.text_tertiary, t!("Checking a fresh checkout…").to_owned())
    } else if setup.stale {
        (
            t.warn,
            t!("sikemux.json changed · last checked {ago}", ago = ago),
        )
    } else if let Some(failed) = failed {
        let step_n = numbered(last, failed);
        (
            t.danger,
            match step_n {
                Some(at) => t!("Failed at step {at} · {ago}", at = at, ago = ago),
                None => t!("Failed: {step}", step = failed.label.clone()),
            },
        )
    } else {
        (t.text_tertiary, t!("Verified {ago}", ago = ago))
    };

    let (checking, folder_chk) = (this.clone(), folder.to_owned());
    let verify_btn = Button::new("home-setup-verify", t!("Verify setup"), Variant::Outline)
        .sized(24., 9., TEXT_XS)
        .disabled(setup.checking)
        .on_click(move |_, _, cx| {
            let folder = folder_chk.clone();
            checking.update(cx, |bench, cx| bench.check_setup(&folder, cx));
        });

    let fix_btn = failed
        .filter(|_| !setup.stale && !setup.checking)
        .map(|failed| {
            let prompt = format!(
                "Load the project-setup skill. setup_check failed on the project in {folder} at `{}`: {}. Its log is {}. Fix sikemux.json or what it runs, and prove it again.",
                failed.command,
                failed.last_line.clone().unwrap_or_default(),
                failed.log.clone().unwrap_or_else(PathBuf::new).display(),
            );
            let fixing = this.clone();
            Button::new("home-setup-fix", t!("Fix"), Variant::Primary)
                .icon(Icon::Sparkle)
                .sized(24., 9., TEXT_XS)
                .on_click(move |_, window, cx| {
                    let prompt = prompt.clone();
                    fixing.update(cx, |bench, cx| bench.setup_agent(prompt, window, cx));
                })
        });

    let control = div()
        .min_w_0()
        .max_w_full()
        .flex()
        .items_center()
        .justify_end()
        .gap(SPACE_2)
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(status_color)
                .child(status_text),
        )
        .child(div().flex_none().child(verify_btn))
        .children(fix_btn.map(|btn| div().flex_none().child(btn)))
        .into_any_element();

    value_row(t!("Setup"), None, narrow, control, cx)
}

fn failed_step_row(step: &SetupStep, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let log = step.log.clone();
    div()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .px(px(10.))
        .py(SPACE_1H)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .bg(t.danger.opacity(0.08))
        .rounded(theme::radius_2())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family(theme::mono_font())
                .text_size(theme::ui_text(TEXT_2XS_H))
                .text_color(t.danger)
                .child(
                    step.last_line
                        .clone()
                        .unwrap_or_else(|| step.command.clone()),
                ),
        )
        .children(log.map(|log| {
            div().flex_none().child(
                ui::sign_in::link("home-setup-open-log", t!("Open log"), cx)
                    .underline()
                    .clicks(move |_, _, cx| cx.open_with_system(&log)),
            )
        }))
        .into_any_element()
}

fn config_error_row(error: &ConfigError, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .px(px(10.))
        .py(SPACE_1)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .text_size(theme::ui_text(TEXT_XS))
        .child(
            div()
                .max_w(px(220.))
                .min_w_0()
                .truncate()
                .flex_none()
                .font_family(theme::mono_font())
                .text_color(t.text_secondary)
                .child(error.path.clone()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(t.text_tertiary)
                .child(error.message.clone()),
        )
        .into_any_element()
}

fn summarize_hooks(hooks: &[WorktreeHook]) -> String {
    let mut parts: Vec<&str> = hooks.iter().take(2).map(|h| h.command.as_str()).collect();
    let rest = hooks.len().saturating_sub(2);
    let mut joined = parts.join(" · ");
    if rest > 0 {
        joined.push_str(&format!(" · +{rest}"));
    }
    let _ = &mut parts;
    joined
}

fn numbered(last: &SetupRun, failed: &SetupStep) -> Option<usize> {
    (last.steps.iter())
        .filter(|step| step.kind == StepKind::Create)
        .position(|step| std::ptr::eq(step, failed))
        .map(|at| at + 1)
}
