use std::f32::consts::FRAC_PI_2;
use std::rc::Rc;

use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::{
    div, px, radians, Anchor, AnyElement, App, Context, Entity, FontWeight, Hsla,
    InteractiveElement, IntoElement, ParentElement, SharedString, Styled, Transformation,
};
use sikemux_calls::agent_updates::Updating;
use sikemux_view::agent_accounts::CliStatus as AgentStatus;
use sikemux_view::workspace::LauncherInfo;

use crate::hosts::Place;
use crate::icons::Icon;
use crate::rail::Rail;
use crate::theme::{self, Tokens, SPACE_1, SPACE_1H, SPACE_2, TEXT_2XS, TEXT_SM};
use crate::ui::{self, Clicks};
use crate::workbench::Workbench;

pub(super) fn picker(bench: &Workbench, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let launcher = bench.launcher();
    let (mark, label) = match launcher {
        _ if bench.rails.all_harnesses => (
            Some(
                ui::icon(Icon::Inbox, 16.)
                    .text_color(t.text_secondary)
                    .into_any_element(),
            ),
            t!("All harnesses").to_owned(),
        ),
        Some(launcher) => (
            Some(ui::mark(&launcher.provider, 16., cx)),
            harness_label(bench, launcher),
        ),
        None => (None, t!("Agents").to_owned()),
    };
    let name = ui::text(label, TEXT_SM, FontWeight::SEMIBOLD)
        .letter_spacing(-0.015)
        .text_color(t.text_primary);
    let this = cx.entity();
    let menu = ui::menu_button(
        "agent-picker",
        Anchor::TopLeft,
        BaseButton::new("agent-picker-button")
            .accessibility_label(t!("Agent provider"))
            .h(px(28.))
            .px(SPACE_1H)
            .flex()
            .items_center()
            .gap(px(7.))
            .rounded(theme::radius_2())
            .hover(move |style| style.bg(t.surface_hover))
            .children(mark)
            .child(name)
            .child(
                ui::icon(Icon::Chevron, 9.)
                    .with_transformation(Transformation::rotate(radians(FRAC_PI_2)))
                    .text_color(t.text_tertiary),
            ),
        move |popup, window, cx| {
            let place = this.read(cx).place();
            if !this.read(cx).agent_setup.knows(&place) {
                let reading = this.clone();
                cx.defer(move |cx| {
                    reading.update(cx, crate::agents::setup::read);
                });
            }
            let shown = Rc::new(std::cell::RefCell::new(Harnesses::of(this.read(cx))));
            let watched = this.clone();
            cx.observe_in(&this, window, move |menu, bench, window, cx| {
                let now = Harnesses::of(bench.read(cx));
                if *shown.borrow() == now {
                    return;
                }
                *shown.borrow_mut() = now.clone();
                let bench = watched.clone();
                menu.rebuild(window, cx, move |popup, _, cx| {
                    harness_items(popup, &now, &bench, cx)
                });
            })
            .detach();
            let now = Harnesses::of(this.read(cx));
            harness_items(popup, &now, &this, cx)
        },
    );
    div().ml(px(-6.)).child(menu).into_any_element()
}

fn harness_label(bench: &Workbench, launcher: &LauncherInfo) -> String {
    bench.agent_name(&launcher.provider).to_owned()
}

#[derive(Clone, Copy, PartialEq)]
enum Upkeep {
    Idle,
    Behind,
    Running,
    Failed,
}

#[derive(Clone, PartialEq)]
struct Harness {
    kind: String,
    label: String,
    peak: Option<u32>,
    upkeep: Upkeep,
}

#[derive(Clone, PartialEq)]
struct Harnesses {
    place: Place,
    chosen: Option<String>,
    installed: Vec<Harness>,
    missing: Vec<Harness>,
}

impl Harnesses {
    fn of(bench: &Workbench) -> Self {
        let place = bench.place();
        let found = bench.agent_setup.on(&place).unwrap_or_default();
        let found_of = |kind: &str| found.iter().find(|found| found.kind == kind);
        let mut installed: Vec<Harness> = Vec::new();
        for launcher in bench.launchers() {
            if launcher.status.as_deref() == Some("missing")
                || installed.iter().any(|each| each.kind == launcher.provider)
            {
                continue;
            }
            let current = bench
                .launcher_of_kind(&launcher.provider)
                .unwrap_or(launcher);
            let upkeep = match found_of(&launcher.provider) {
                Some(found) if found.updating_now() => Upkeep::Running,
                Some(found) if found.update_to().is_some() => Upkeep::Behind,
                _ => Upkeep::Idle,
            };
            installed.push(Harness {
                kind: launcher.provider.clone(),
                label: harness_label(bench, current),
                peak: bench
                    .usage_peak(&current.id, None)
                    .map(|peak| peak.round() as u32),
                upkeep,
            });
        }
        let missing = found
            .iter()
            .filter(|found| matches!(found.status, AgentStatus::Missing) && found.has_install())
            .filter(|found| installed.iter().all(|each| each.kind != found.kind))
            .filter(|found| {
                !bench
                    .reads
                    .catalog
                    .kind(&found.kind)
                    .is_some_and(|entry| entry.custom)
            })
            .map(|found| Harness {
                kind: found.kind.clone(),
                label: bench.agent_name(&found.kind).to_owned(),
                peak: None,
                upkeep: match &found.updating {
                    Some(Updating::Queued | Updating::Running { .. }) => Upkeep::Running,
                    Some(Updating::Failed { .. }) => Upkeep::Failed,
                    None => Upkeep::Idle,
                },
            })
            .collect();
        let chosen = match bench.rails.all_harnesses {
            true => None,
            false => bench.launcher().map(|launcher| launcher.provider.clone()),
        };
        Self {
            place,
            chosen,
            installed,
            missing,
        }
    }
}

fn harness_items(
    mut popup: PopupMenu,
    harnesses: &Harnesses,
    bench: &Entity<Workbench>,
    cx: &App,
) -> PopupMenu {
    let t = Tokens::get(cx).clone();
    let choose = {
        let bench = bench.clone();
        Rc::new(move |choice: &Option<String>, cx: &mut App| {
            let choice = choice.clone();
            bench.update(cx, |bench, cx| {
                bench.rails.all_harnesses = choice.is_none();
                if choice.is_some() {
                    bench.launcher_choice = choice;
                }
                bench.keep_rails(cx);
                bench.redraw_rail(Rail::Agents, cx);
            });
        })
    };
    let glyph_ink = t.text_secondary;
    popup = popup.item(
        ui::marked_item(
            move |_| {
                ui::icon(Icon::Inbox, 12.)
                    .text_color(glyph_ink)
                    .into_any_element()
            },
            harnesses.chosen.is_none(),
            |_, _| {
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(t!("All harnesses"))
                    .into_any_element()
            },
        )
        .on_click({
            let choose = choose.clone();
            move |_, _, cx| choose(&None, cx)
        }),
    );
    for harness in &harnesses.installed {
        let label = harness.label.clone();
        let (kind, upkeep, peak) = (harness.kind.clone(), harness.upkeep, harness.peak);
        let ticked = harnesses.chosen.as_ref() == Some(&harness.kind);
        let update = upkeep_action(bench, &harnesses.place, &kind, |bench, place, kind, cx| {
            crate::agents::setup::update(bench, place, vec![kind], cx)
        });
        let mark_kind = kind.clone();
        popup = popup.item(
            ui::marked_item(
                move |cx| ui::mark(&mark_kind, 14., cx).into_any_element(),
                ticked,
                move |_, cx| {
                    let action = match upkeep {
                        Upkeep::Running => Some(busy(&kind, t!("Updating"), cx)),
                        Upkeep::Behind => Some(chip(&kind, t!("Update"), true, update.clone(), cx)),
                        Upkeep::Idle | Upkeep::Failed => None,
                    };
                    harness_row(&label, peak, action, cx).into_any_element()
                },
            )
            .on_click({
                let (choose, choice) = (choose.clone(), Some(harness.kind.clone()));
                move |_, _, cx| choose(&choice, cx)
            }),
        );
    }
    if harnesses.missing.is_empty() {
        return popup;
    }
    popup = popup.item(
        PopupMenuItem::element(|window, cx| {
            let t = Tokens::get(cx);
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(SPACE_1H)
                .pt(SPACE_1)
                .child(
                    div()
                        .h(px(1.))
                        .ml(-(px(8.) + ui::icon_gutter(window)))
                        .mr(px(-8.))
                        .bg(t.border),
                )
                .child(ui::caps(t!("Not installed"), cx).ml(-ui::icon_gutter(window)))
        })
        .disabled(true),
    );
    for harness in &harnesses.missing {
        let label = harness.label.clone();
        let (kind, upkeep) = (harness.kind.clone(), harness.upkeep);
        let install = upkeep_action(
            bench,
            &harnesses.place,
            &kind,
            crate::agents::setup::install,
        );
        let mark_kind = kind.clone();
        popup = popup.item(ui::marked_item(
            move |cx| ui::mark(&mark_kind, 14., cx).into_any_element(),
            false,
            move |_, cx| {
                let t = Tokens::get(cx);
                let action = match upkeep {
                    Upkeep::Running => busy(&kind, t!("Installing"), cx),
                    Upkeep::Failed => div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(SPACE_1H)
                        .child(
                            ui::text(t!("Failed"), TEXT_2XS, FontWeight::MEDIUM)
                                .text_color(t.danger),
                        )
                        .child(chip(&kind, t!("Retry"), false, install.clone(), cx))
                        .into_any_element(),
                    Upkeep::Idle | Upkeep::Behind => {
                        chip(&kind, t!("Install"), false, install.clone(), cx)
                    }
                };
                let act = install.clone();
                harness_row(&label, None, Some(action), cx)
                    .id(SharedString::from(format!("harness-missing-{kind}")))
                    .clicks(move |_, _, cx| {
                        cx.stop_propagation();
                        if upkeep != Upkeep::Running {
                            act(cx);
                        }
                    })
                    .into_any_element()
            },
        ));
    }
    popup
}

fn upkeep_action(
    bench: &Entity<Workbench>,
    place: &Place,
    kind: &str,
    act: impl Fn(&mut Workbench, Place, String, &mut Context<Workbench>) + 'static,
) -> Rc<dyn Fn(&mut App)> {
    let (bench, place, kind) = (bench.clone(), place.clone(), kind.to_owned());
    Rc::new(move |cx| {
        let (place, kind) = (place.clone(), kind.clone());
        bench.update(cx, |bench, cx| act(bench, place, kind, cx));
    })
}

fn harness_row(
    label: &str,
    peak: Option<u32>,
    action: Option<AnyElement>,
    cx: &App,
) -> gpui_kit::Div {
    let t = Tokens::get(cx);
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(
            div()
                .min_w_0()
                .flex()
                .items_baseline()
                .gap(SPACE_1H)
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(t.text_primary)
                        .child(label.to_owned()),
                )
                .children(peak.map(|peak| {
                    ui::text(format!("{peak}%"), TEXT_2XS, FontWeight::MEDIUM)
                        .flex_none()
                        .font_features(theme::tabular())
                        .text_color(t.text_tertiary)
                })),
        )
        .child(div().flex_1())
        .children(action)
}

fn chip(
    kind: &str,
    word: &'static str,
    accent: bool,
    act: Rc<dyn Fn(&mut App)>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let (ground, ink, hover) = match accent {
        true => (
            Hsla {
                a: 0.14,
                ..t.accent
            },
            t.accent,
            Hsla {
                a: 0.24,
                ..t.accent
            },
        ),
        false => (t.surface_hover, t.text_primary, t.surface_active),
    };
    div()
        .id(SharedString::from(format!("harness-{word}-{kind}")))
        .flex_none()
        .h(px(18.))
        .w(px(50.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme::radius_1())
        .bg(ground)
        .hover(move |style| style.bg(hover))
        .child(ui::text(word, TEXT_2XS, FontWeight::MEDIUM).text_color(ink))
        .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
            cx.stop_propagation()
        })
        .clicks(move |_, _, cx| {
            cx.stop_propagation();
            act(cx);
        })
        .into_any_element()
}

fn busy(kind: &str, word: &'static str, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .id(SharedString::from(format!("harness-busy-{kind}")))
        .flex()
        .flex_none()
        .items_center()
        .gap(SPACE_1H)
        .child(ui::sign_in::spinner("harness-upkeep", cx))
        .child(ui::text(word, TEXT_2XS, FontWeight::MEDIUM).text_color(t.text_secondary))
        .into_any_element()
}
