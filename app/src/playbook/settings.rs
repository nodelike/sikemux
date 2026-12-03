use std::path::{Path, PathBuf};

use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, ClipboardItem, Context, Div, Entity, FontWeight, Hsla,
    InteractiveElement, IntoElement, ParentElement, SharedString, Styled,
};
use sikemux_calls::board::{BoardSettingsParams, Landing};
use sikemux_calls::call;
use sikemux_calls::landing::SetLandedMeansParams;
use sikemux_calls::setup::{Outcome, SetupParams, SetupRun, SetupState, SetupStep, StepKind};
use sikemux_calls::triggers::{HoldTriggerParams, TriggerParams};
use sikemux_calls::workspace::RemoveProjectParams;
use sikemux_corekit::tasks::config::{ConfigError, ConfigLoad, WorktreeHook};
use sikemux_view::chat::TriggerWhen;
use sikemux_view::playbook::{Lands, Playbook, RunsAlone};
use sikemux_view::prefs::PreferenceChange;
use sikemux_view::turn::{Landed, LandedMeans, LandingHistory};

use super::new_trigger;
use super::said;
use super::{inherited_profile_name, section_head, PlaybookTab};
use crate::core::Target;
use crate::icons::Icon;
use crate::send_to::Recipient;
use crate::theme::{
    self, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, TEXT_2XS, TEXT_2XS_H, TEXT_SM, TEXT_XS,
    TEXT_XS_H,
};
use crate::toast;
use crate::ui::{self, select, Button, Clicks, Field, IconButton, Pick, Segmented, Variant};
use crate::workbench::Workbench;

const EXAMPLE_PORT: u16 = 21040;
const GUTTER_WIDTH: f32 = 168.;
const GUTTER_GAP: f32 = 28.;

const MEANS: [(Landed, &str); 3] = [
    (Landed::Committed, n!("Committed")),
    (Landed::Pushed, n!("Pushed")),
    (Landed::Merged, n!("Merged")),
];

pub(super) const WEEKDAYS: [&str; 7] = [
    n!("Sunday"),
    n!("Monday"),
    n!("Tuesday"),
    n!("Wednesday"),
    n!("Thursday"),
    n!("Friday"),
    n!("Saturday"),
];

impl Workbench {
    pub(super) fn reload_setup(&self, folder: &str, cx: &mut Context<Self>) {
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
        let to = crate::send_to::choices(self)
            .into_iter()
            .map(|choice| choice.to)
            .find(|to| matches!(to, Recipient::NewChat { .. }));
        if let Some(to) = to {
            crate::send_to::send(self, to, async move { Some(prompt) }, window, cx);
        }
    }
}

pub(super) fn filter_count(
    bench: &Workbench,
    settings: &PlaybookTab,
    playbook: Option<&Playbook>,
    folder: &str,
    query: &str,
    cx: &App,
) -> usize {
    if query.is_empty() {
        return 0;
    }
    let mut hits = 0usize;
    let check_text = settings.check.read(cx).value().to_lowercase();
    let static_rows = [
        format!("folder path {folder}"),
        "space".to_owned(),
        "browser profile".to_owned(),
        "language servers lsp trust".to_owned(),
        "new chats start in a worktree".to_owned(),
        "who lands agents you".to_owned(),
        "landed means committed pushed merged".to_owned(),
        "branch git".to_owned(),
        "when a turn ends".to_owned(),
        format!("check command {check_text}"),
        "new checkouts setup verify fresh checkout sikemux.json".to_owned(),
        "ports heavy commands one at a time".to_owned(),
        "remove from sikemux".to_owned(),
    ];
    for hay in &static_rows {
        if hay.contains(query) {
            hits += 1;
        }
    }
    if let Some(playbook) = playbook {
        for line in &playbook.automation {
            if let RunsAlone::Trigger { title, when, .. } = line {
                let hay = format!("{} {}", title, schedule(when)).to_lowercase();
                if hay.contains(query) {
                    hits += 1;
                }
            }
        }
    }
    let _ = bench;
    hits
}

pub(super) fn page(
    bench: &Workbench,
    settings: &PlaybookTab,
    playbook: Option<&Playbook>,
    folder: &str,
    query: &str,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Vec<AnyElement> {
    let t = Tokens::get(cx).clone();
    let wide = settings.wide_gutter();
    let narrow_rows = !settings.wide_rows();
    let mut groups: Vec<AnyElement> = Vec::new();

    if let Some(general_rows) = general_group(bench, settings, folder, query, narrow_rows, this, cx)
    {
        groups.push(gutter_group(
            t!("General"),
            None,
            t!("Where this project lives on this host."),
            None,
            general_rows,
            wide,
            groups.is_empty(),
            cx,
        ));
    }

    if let Some(work_rows) = work_landing_group(
        bench,
        settings,
        playbook,
        folder,
        query,
        narrow_rows,
        this,
        cx,
    ) {
        groups.push(gutter_group(
            t!("Work & landing"),
            None,
            t!("Where agents work, and when their work counts."),
            None,
            work_rows,
            wide,
            groups.is_empty(),
            cx,
        ));
    }

    if let Some((setup_action, setup_rows)) =
        checkouts_setup_group(settings, folder, query, narrow_rows, this, cx)
    {
        groups.push(gutter_group(
            t!("Checkouts & setup"),
            None,
            t!("How a fresh checkout gets ready."),
            setup_action,
            setup_rows,
            wide,
            groups.is_empty(),
            cx,
        ));
    }

    if let Some((auto_count, auto_action, auto_rows)) =
        automation_group(playbook, folder, query, narrow_rows, this, cx)
    {
        groups.push(gutter_group(
            t!("Automation"),
            auto_count,
            t!("Work that starts by itself, on a clock or an event."),
            auto_action,
            auto_rows,
            wide,
            groups.is_empty(),
            cx,
        ));
    }

    if let Some(remove_el) =
        remove_footer(bench, settings, folder, query, wide, narrow_rows, this, cx)
    {
        groups.push(remove_el);
    }

    if groups.is_empty() && !query.is_empty() {
        return vec![div()
            .py(px(24.))
            .text_size(theme::ui_text(TEXT_XS_H))
            .text_color(t.text_tertiary)
            .child(t!("Nothing in Settings matches “{query}”.", query = query))
            .into_any_element()];
    }

    let form = settings
        .new_trigger
        .as_ref()
        .map(|form| new_trigger::sheet(form, folder, this, cx));

    vec![div()
        .w_full()
        .min_w_0()
        .relative()
        .when(form.is_some(), |wrap| wrap.min_h(px(600.)))
        .flex()
        .flex_col()
        .children(groups)
        .children(form)
        .into_any_element()]
}

#[allow(clippy::too_many_arguments)]
fn gutter_group(
    title: &str,
    count: Option<SharedString>,
    desc: &str,
    action: Option<AnyElement>,
    rows: Vec<AnyElement>,
    wide: bool,
    first: bool,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let body = hairline_stack(rows, t.line_soft);
    if wide {
        div()
            .w_full()
            .min_w_0()
            .when(!first, |sec| {
                sec.border_t(theme::border())
                    .border_color(t.border)
                    .pt(px(16.))
            })
            .pb(px(20.))
            .flex()
            .items_start()
            .gap(px(GUTTER_GAP))
            .child(
                div()
                    .w(px(GUTTER_WIDTH))
                    .flex_none()
                    .pt(px(6.))
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(SPACE_1H)
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_baseline()
                            .gap(SPACE_2)
                            .child(ui::caps(title, cx).min_w_0().whitespace_normal())
                            .children(count.map(|c| {
                                div()
                                    .flex_none()
                                    .text_size(theme::ui_text(TEXT_2XS))
                                    .font_features(theme::tabular())
                                    .text_color(t.text_tertiary)
                                    .child(c)
                            })),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(theme::ui_text(TEXT_2XS_H))
                            .line_height(theme::ui_text(16.))
                            .text_color(t.text_tertiary)
                            .whitespace_normal()
                            .child(desc.to_owned()),
                    )
                    .children(action),
            )
            .child(div().flex_1().min_w_0().mx(px(-10.)).child(body))
            .into_any_element()
    } else {
        div()
            .w_full()
            .min_w_0()
            .pb(px(22.))
            .flex()
            .flex_col()
            .child(section_head(title, count, None, action, cx))
            .child(div().min_w_0().mx(px(-10.)).child(body))
            .into_any_element()
    }
}

fn hairline_stack(rows: Vec<AnyElement>, line: Hsla) -> AnyElement {
    let mut children = Vec::with_capacity(rows.len() * 2);
    for (ix, row) in rows.into_iter().enumerate() {
        if ix > 0 {
            children.push(
                div()
                    .mx(px(10.))
                    .h(theme::border())
                    .bg(line)
                    .into_any_element(),
            );
        }
        children.push(row);
    }
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .children(children)
        .into_any_element()
}

fn setting_row(
    label: impl Into<SharedString>,
    hint: Option<SharedString>,
    keep_hint: bool,
    narrow: bool,
    control: AnyElement,
    cx: &App,
) -> AnyElement {
    layout_row(label, hint, keep_hint, narrow, false, control, cx)
}

fn value_row(
    label: impl Into<SharedString>,
    hint: Option<SharedString>,
    narrow: bool,
    control: AnyElement,
    cx: &App,
) -> AnyElement {
    layout_row(label, hint, false, narrow, true, control, cx)
}

fn layout_row(
    label: impl Into<SharedString>,
    hint: Option<SharedString>,
    keep_hint: bool,
    narrow: bool,
    shrink_control: bool,
    control: AnyElement,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let label: SharedString = label.into();
    if narrow && keep_hint {
        div()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .px(px(10.))
            .py(px(6.))
            .flex()
            .flex_col()
            .gap(SPACE_1)
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(SPACE_2H)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(theme::ui_text(TEXT_SM))
                            .text_color(t.text_primary)
                            .child(label),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(SPACE_1H)
                            .child(control),
                    ),
            )
            .children(hint.map(|h| {
                div()
                    .min_w_0()
                    .text_size(theme::ui_text(TEXT_2XS_H))
                    .line_height(theme::ui_text(15.))
                    .text_color(t.text_tertiary)
                    .whitespace_normal()
                    .child(h)
            }))
            .into_any_element()
    } else {
        let shown_hint = (!narrow).then_some(hint).flatten();
        let has_hint = shown_hint.is_some();
        div()
            .w_full()
            .min_w_0()
            .min_h(px(34.))
            .overflow_hidden()
            .px(px(10.))
            .py(px(4.))
            .flex()
            .items_center()
            .gap(SPACE_2H)
            .child(
                div()
                    .when(shrink_control, |el| el.flex_none())
                    .when(!shrink_control && !has_hint, |el| {
                        el.flex_1().min_w_0().truncate()
                    })
                    .when(!shrink_control && has_hint, |el| {
                        el.min_w_0().flex_shrink(1.).truncate()
                    })
                    .text_size(theme::ui_text(TEXT_SM))
                    .text_color(t.text_primary)
                    .whitespace_nowrap()
                    .child(label),
            )
            .children(shown_hint.map(|h| {
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(theme::ui_text(TEXT_2XS_H))
                    .text_color(t.text_tertiary)
                    .child(h)
            }))
            .child(
                div()
                    .when(shrink_control && !has_hint, |el| {
                        el.flex_1().min_w_0().justify_end()
                    })
                    .when(shrink_control && has_hint, |el| {
                        el.min_w_0().flex_shrink(1.).justify_end()
                    })
                    .when(!shrink_control, |el| el.flex_none())
                    .flex()
                    .items_center()
                    .gap(SPACE_1H)
                    .child(control),
            )
            .into_any_element()
    }
}

fn value_pill(text: impl Into<SharedString>, mono: bool, cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .h(px(24.))
        .px(px(8.))
        .min_w_0()
        .max_w_full()
        .overflow_hidden()
        .rounded(theme::radius_2())
        .bg(t.surface_hover.opacity(0.75))
        .flex()
        .items_center()
        .when(mono, |el| {
            el.font_family(theme::mono_font())
                .text_size(theme::ui_text(TEXT_2XS_H))
        })
        .when(!mono, |el| el.text_size(theme::ui_text(TEXT_XS)))
        .text_color(t.text_secondary)
        .child(div().min_w_0().truncate().child(text.into()))
}

fn match_row(query: &str, hay: &str) -> bool {
    query.is_empty() || hay.to_lowercase().contains(query)
}

fn general_group(
    bench: &Workbench,
    settings: &PlaybookTab,
    folder: &str,
    query: &str,
    narrow: bool,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Option<Vec<AnyElement>> {
    let mut rows = Vec::new();
    let project = bench.project_at(folder);

    if match_row(query, &format!("folder path {folder}")) {
        let copied = folder.to_owned();
        let copy_this = this.clone();
        let reveal_path = PathBuf::from(folder);
        let controls = div()
            .min_w_0()
            .max_w_full()
            .flex()
            .items_center()
            .justify_end()
            .gap(SPACE_1)
            .child(value_pill(short_path(folder), true, cx).max_w(px(240.)))
            .child(
                div().flex_none().child(
                    IconButton::new("home-set-copy-path", Icon::Copy, t!("Copy path"))
                        .small()
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                            copy_this.update(cx, |bench, cx| {
                                bench.notify(toast::success(t!("Path copied")), cx)
                            });
                        }),
                ),
            )
            .child(
                div().flex_none().child(
                    IconButton::new("home-set-reveal-path", Icon::Folder, t!("Reveal in Finder"))
                        .small()
                        .on_click(move |_, _, cx| cx.reveal_path(&reveal_path)),
                ),
            )
            .into_any_element();
        rows.push(value_row(t!("Folder"), None, narrow, controls, cx));
    }

    if match_row(query, "space") {
        rows.push(setting_row(
            t!("Space"),
            None,
            false,
            narrow,
            settings.space.view().into_any_element(),
            cx,
        ));
    }

    if let Some(project) = project.filter(|_| match_row(query, "browser profile default")) {
        let preferences = bench.preferences();
        let pinned_profile_id = preferences.project_browser_profiles.get(folder).cloned();
        let inherited_name = inherited_profile_name(bench, folder);
        let trigger = crate::browser_profiles::profile_picker_trigger(
            SharedString::from(format!("home-set-browser-profile-{}", project.id)),
            bench,
            this.downgrade(),
            crate::browser_profiles::PickerMode::Playbook {
                folder: folder.to_owned(),
                project_name: project.name.clone(),
                pinned_profile_id,
                inherited_name,
            },
            gpui_kit::Anchor::TopRight,
            false,
        )
        .into_any_element();
        let hint = project.browser_profile.as_ref().map(|resolved| {
            let text: SharedString = match resolved.source {
                sikemux_view::browser_profiles::ProfileSource::Playbook => t!("pinned here").into(),
                sikemux_view::browser_profiles::ProfileSource::Space => {
                    match resolved.source_label.as_deref() {
                        Some(space) if !space.is_empty() => format!("from Space {space}").into(),
                        _ => t!("from Space").into(),
                    }
                }
                _ => t!("global default").into(),
            };
            text
        });
        rows.push(setting_row(
            t!("Browser profile"),
            hint,
            false,
            narrow,
            trigger,
            cx,
        ));
    }

    if match_row(query, "language servers lsp trust") {
        let on = crate::editor::language_servers_allowed(bench, folder);
        let (this_lsp, folder_lsp) = (this.clone(), folder.to_owned());
        let sw = Switch::new("home-set-lsp")
            .checked(on)
            .on_change(move |checked, _, cx| {
                let folder = folder_lsp.clone();
                let allowed = *checked;
                this_lsp.update(cx, |bench, _| {
                    crate::editor::allow_language_servers(bench, folder, allowed);
                });
            })
            .into_any_element();
        rows.push(setting_row(
            t!("Language servers"),
            Some(t!("Runs project code. Only allow for projects you trust.").into()),
            true,
            narrow,
            sw,
            cx,
        ));
    }

    let is_git_root = project.is_some_and(|p| p.git.is_some());
    if !is_git_root {
        if let Some(repos) = settings.repos.as_ref().filter(|r| r.len() > 1) {
            if match_row(query, "default git repository") {
                let preferences = bench.preferences();
                let chosen = preferences.default_git_repos.get(folder).cloned();
                let current_label = chosen
                    .as_deref()
                    .and_then(|p| {
                        Path::new(p)
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                    })
                    .unwrap_or_else(|| t!("Ask each time").to_owned());
                let mut picks = vec![Pick::new("", t!("Ask each time"))];
                for repo in repos {
                    picks.push(Pick::new(repo.path.clone(), repo.name.clone()));
                }
                let (this_git, folder_git, map_git) = (
                    this.clone(),
                    folder.to_owned(),
                    preferences.default_git_repos.clone(),
                );
                let picker = select(
                    "home-set-git-repo",
                    current_label,
                    picks,
                    Some(chosen.unwrap_or_default().into()),
                    false,
                    move |key, _, cx| {
                        let pick = (!key.is_empty()).then(|| key.to_string());
                        let (folder, map) = (folder_git.clone(), map_git.clone());
                        this_git.update(cx, |bench, _| {
                            bench.set_project_map(
                                PreferenceChange::DefaultGitRepos,
                                map,
                                &folder,
                                pick,
                            );
                        });
                    },
                    cx,
                );
                rows.push(setting_row(
                    t!("Default git repository"),
                    None,
                    false,
                    narrow,
                    picker,
                    cx,
                ));
            }
        }
    }

    (!rows.is_empty()).then_some(rows)
}

#[allow(clippy::too_many_arguments)]
fn work_landing_group(
    bench: &Workbench,
    settings: &PlaybookTab,
    playbook: Option<&Playbook>,
    folder: &str,
    query: &str,
    narrow: bool,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Option<Vec<AnyElement>> {
    let mut rows = Vec::new();
    let project = bench.project_at(folder);

    if match_row(query, "new chats start in a worktree edits branch") {
        let on = project.is_some_and(|p| p.worktree_default);
        let preferences = bench.preferences();
        let (this_wt, folder_wt, map_wt) = (
            this.clone(),
            folder.to_owned(),
            preferences.agent_worktree_defaults.clone(),
        );
        let sw = Switch::new("home-set-worktree")
            .checked(on)
            .on_change(move |checked, _, cx| {
                let (folder, map) = (folder_wt.clone(), map_wt.clone());
                let val = *checked;
                this_wt.update(cx, |bench, _| {
                    bench.set_project_map(
                        PreferenceChange::AgentWorktreeDefaults,
                        map,
                        &folder,
                        val.then_some(true),
                    );
                });
            })
            .into_any_element();
        rows.push(setting_row(
            t!("New chats start in a worktree"),
            Some(t!("Edits stay off your branch until merged").into()),
            false,
            narrow,
            sw,
            cx,
        ));
    }

    if let Some(playbook) = playbook {
        let lands = playbook.landing.lands;
        let means = playbook.landing.means.as_ref();
        let history = means.and_then(|m| m.history.as_ref());

        if match_row(query, "who lands agents you") {
            let (this_l, folder_l) = (this.clone(), folder.to_owned());
            let seg = Segmented::words(
                "home-set-who-lands",
                vec![
                    (SharedString::from(t!("Agents")), None),
                    (SharedString::from(t!("You")), None),
                ],
                usize::from(lands == Lands::Person),
            )
            .on_select(move |at, _, cx| {
                let landing = if *at == 1 {
                    Landing::Person
                } else {
                    Landing::Core
                };
                let folder = folder_l.clone();
                this_l.update(cx, |bench, cx| set_landing(bench, folder, landing, cx));
            })
            .into_any_element();
            let hint = match lands {
                Lands::Agents => t!("They land their own work once its checks pass"),
                Lands::Person => t!("Nothing counts as landed until you land it"),
            };
            rows.push(setting_row(
                t!("Who lands"),
                Some(hint.into()),
                false,
                narrow,
                seg,
                cx,
            ));
        }

        if let Some(means) =
            means.filter(|_| match_row(query, "landed means committed pushed merged"))
        {
            let chosen = MEANS
                .iter()
                .position(|(l, _)| *l == means.means)
                .unwrap_or(usize::MAX);
            let (this_m, folder_m) = (this.clone(), folder.to_owned());
            let seg = Segmented::words(
                "home-set-landed-means",
                MEANS
                    .iter()
                    .map(|(_, word)| (SharedString::from(crate::i18n::tr(word)), None))
                    .collect(),
                chosen,
            )
            .on_select(move |at, _, cx| {
                let Some((landed, _)) = MEANS.get(*at) else {
                    return;
                };
                let (folder, landed) = (folder_m.clone(), *landed);
                this_m.update(cx, |bench, cx| {
                    let asked = bench.target().request_typed::<call::SetLandedMeans>(
                        SetLandedMeansParams {
                            project: folder,
                            means: Some(landed),
                        },
                    );
                    bench.report(
                        asked,
                        t!("What landed means was not changed"),
                        |bench, _, cx| bench.notify(toast::success(t!("Landing changed")), cx),
                        cx,
                    );
                });
            })
            .into_any_element();
            let hint = means_hint(means);
            rows.push(setting_row(
                t!("Landed means"),
                Some(hint.into()),
                false,
                narrow,
                seg,
                cx,
            ));
        }

        let branch = history
            .map(|h| h.branch.as_str())
            .or_else(|| {
                project
                    .and_then(|p| p.git.as_ref())
                    .map(|g| g.branch.as_str())
            })
            .filter(|b| !b.is_empty());
        if let Some(branch) = branch.filter(|b| match_row(query, &format!("branch {b}"))) {
            rows.push(value_row(
                t!("Branch"),
                None,
                narrow,
                value_pill(branch.to_owned(), true, cx).into_any_element(),
                cx,
            ));
        }

        if match_row(query, "when a turn ends done checks pass") {
            rows.push(value_row(
                t!("When a turn ends"),
                None,
                narrow,
                done_chip(lands, means.map(|m| m.means), cx),
                cx,
            ));
        }
    }

    let check_val = settings.check.read(cx).value().to_string();
    if match_row(query, &format!("check command {check_val}")) {
        let invalid = settings
            .config
            .as_ref()
            .is_some_and(|c| matches!(c.load, ConfigLoad::Invalid { .. }));
        let hint = invalid.then(|| {
            SharedString::from(t!(
                "sikemux.json has mistakes; fix them to change the check."
            ))
        });
        rows.push(setting_row(
            t!("Check command"),
            hint,
            invalid,
            narrow,
            div()
                .w(px(220.))
                .child(Field::new(&settings.check).small().mono())
                .into_any_element(),
            cx,
        ));
    }

    (!rows.is_empty()).then_some(rows)
}

fn checkouts_setup_group(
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
            ConfigLoad::Valid { .. } if !cfg.trusted => {
                if match_row(query, "sikemux.json trust not trusted") {
                    let (this_tr, folder_tr) = (this.clone(), folder.to_owned());
                    rows.push(setting_row(
                        "sikemux.json",
                        Some(t!("Sikemux asks before it runs any of its commands.").into()),
                        true,
                        narrow,
                        Button::new("home-set-trust", t!("Trust"), Variant::Outline)
                            .sized(24., 9., TEXT_XS)
                            .on_click(move |_, _, cx| {
                                let folder = folder_tr.clone();
                                this_tr.update(cx, |bench, cx| bench.trust_config(&folder, cx));
                            })
                            .into_any_element(),
                        cx,
                    ));
                }
            }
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

fn automation_group(
    playbook: Option<&Playbook>,
    folder: &str,
    query: &str,
    narrow: bool,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Option<(Option<SharedString>, Option<AnyElement>, Vec<AnyElement>)> {
    let t = Tokens::get(cx).clone();
    let triggers: Vec<&RunsAlone> = playbook
        .map(|p| {
            p.automation
                .iter()
                .filter(|line| matches!(line, RunsAlone::Trigger { .. }))
                .collect()
        })
        .unwrap_or_default();

    let shown: Vec<&RunsAlone> = triggers
        .iter()
        .copied()
        .filter(|line| {
            let RunsAlone::Trigger { title, when, .. } = line else {
                return false;
            };
            match_row(
                query,
                &format!("{} {} automation trigger", title, schedule(when)),
            )
        })
        .collect();

    if !query.is_empty() && shown.is_empty() {
        return None;
    }

    let action = Some(new_trigger::entry(folder, this));
    let count = (!triggers.is_empty()).then(|| SharedString::from(triggers.len().to_string()));

    let rows: Vec<AnyElement> = if shown.is_empty() {
        vec![div()
            .px(px(10.))
            .py(px(7.))
            .text_size(theme::ui_text(TEXT_XS))
            .text_color(t.text_tertiary)
            .child(t!(
                "Nothing yet. Ask any agent to do something on a schedule, or when CI ends, and it shows here."
            ))
            .into_any_element()]
    } else {
        shown
            .into_iter()
            .map(|line| trigger_row(line, narrow, this, cx))
            .collect()
    };

    Some((count, action, rows))
}

fn trigger_row(line: &RunsAlone, narrow: bool, this: &Entity<Workbench>, cx: &App) -> AnyElement {
    let RunsAlone::Trigger {
        id,
        title,
        when,
        paused,
        ..
    } = line
    else {
        return div().into_any_element();
    };
    let t = Tokens::get(cx).clone();
    let is_paused = paused.is_some();
    let when_label = schedule(when);
    let address = match when {
        TriggerWhen::Webhook { url } if !url.is_empty() => Some(address_chip(*id, url, this)),
        _ => None,
    };
    let sw = {
        let (this_sw, id) = (this.clone(), *id);
        Switch::new(SharedString::from(format!("home-trig-sw-{id}")))
            .checked(!is_paused)
            .on_change(move |checked, _, cx| {
                let pause = !*checked;
                this_sw.update(cx, |bench, cx| {
                    let asked =
                        bench
                            .target()
                            .request_typed::<call::HoldTrigger>(HoldTriggerParams {
                                trigger: id,
                                paused: pause,
                            });
                    bench.report(
                        asked,
                        t!("It was not changed"),
                        move |bench, _, cx| {
                            bench.notify(
                                toast::success(if pause { t!("Paused") } else { t!("Resumed") }),
                                cx,
                            );
                        },
                        cx,
                    );
                });
            })
    };
    let rm = {
        let (this_rm, id) = (this.clone(), *id);
        IconButton::new(
            SharedString::from(format!("home-trig-rm-{id}")),
            Icon::Trash,
            t!("Remove"),
        )
        .small()
        .on_click(move |_, _, cx| {
            this_rm.update(cx, |bench, cx| {
                let asked = bench
                    .target()
                    .request_typed::<call::RemoveTrigger>(TriggerParams { trigger: id });
                bench.report(
                    asked,
                    t!("It was not removed"),
                    |bench, _, cx| bench.notify(toast::success(t!("Removed")), cx),
                    cx,
                );
            });
        })
    };

    let controls = div()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .children(address)
        .when(!narrow, |row| {
            row.child(
                div()
                    .max_w(px(220.))
                    .truncate()
                    .text_size(theme::ui_text(TEXT_XS))
                    .text_color(t.text_tertiary)
                    .child(when_label.clone()),
            )
        })
        .child(sw)
        .child(rm)
        .into_any_element();

    let label = if title.trim().is_empty() {
        when_label
    } else {
        title.clone()
    };
    setting_row(label, None, false, narrow, controls, cx)
}

fn address_chip(id: u64, url: &str, this: &Entity<Workbench>) -> AnyElement {
    let (copied, this) = (url.to_owned(), this.clone());
    IconButton::new(
        SharedString::from(format!("home-trig-copy-{id}")),
        Icon::Copy,
        t!("Copy webhook address"),
    )
    .small()
    .on_click(move |_, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
        this.update(cx, |bench, cx| {
            bench.notify(toast::success(t!("Address copied")), cx)
        });
    })
    .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn remove_footer(
    bench: &Workbench,
    settings: &PlaybookTab,
    folder: &str,
    query: &str,
    wide: bool,
    narrow: bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> Option<AnyElement> {
    let t = Tokens::get(cx).clone();
    let place = bench.place();
    let can_remove = bench
        .view_at(&place)
        .is_some_and(|view| view.workspace.projects.len() >= 2);
    if !can_remove || !match_row(query, "remove from sikemux forgets") {
        return None;
    }
    let project = bench.project_at(folder)?;
    let name = project.name.clone();
    let path = project.path.clone();
    let forgets = t!("Forgets its chats, memory and settings here. The folder stays.");

    let row = if settings.confirm_remove {
        let (this_no, folder_no) = (this.clone(), folder.to_owned());
        let (this_yes, place_yes, path_yes) = (this.clone(), place.clone(), path.clone());
        let controls = div()
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .child(
                Button::new("home-set-remove-no", t!("Cancel"), Variant::Ghost)
                    .sized(24., 9., TEXT_XS)
                    .on_click(move |_, _, cx| {
                        let folder = folder_no.clone();
                        this_no.update(cx, |bench, cx| {
                            if let Some(tab) = bench.settings_of(&folder) {
                                tab.confirm_remove = false;
                            }
                            bench.parts.redraw_stage(cx);
                        });
                    }),
            )
            .child(
                BaseButton::new("home-set-remove-yes")
                    .h(px(24.))
                    .px(px(10.))
                    .rounded(theme::radius_2())
                    .bg(t.danger.opacity(0.22))
                    .text_size(theme::ui_text(TEXT_XS))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.danger)
                    .hover({
                        let bg = t.danger.opacity(0.32);
                        move |s| s.bg(bg)
                    })
                    .on_click(move |_, _, cx| {
                        let (place, path) = (place_yes.clone(), path_yes.clone());
                        this_yes.update(cx, |bench, _| {
                            Target::new(&bench.asks, place)
                                .call_typed::<call::RemoveProject>(RemoveProjectParams { path });
                        });
                    })
                    .child(t!("Remove")),
            )
            .into_any_element();
        setting_row(
            t!("Remove {name}?", name = name),
            Some(forgets.into()),
            true,
            narrow,
            controls,
            cx,
        )
    } else {
        let (this_ask, folder_ask) = (this.clone(), folder.to_owned());
        let btn = BaseButton::new("home-set-remove-ask")
            .h(px(24.))
            .px(px(10.))
            .rounded(theme::radius_2())
            .text_size(theme::ui_text(TEXT_XS))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_secondary)
            .hover({
                let bg = t.danger.opacity(0.14);
                let fg = t.danger;
                move |s| s.bg(bg).text_color(fg)
            })
            .on_click(move |_, _, cx| {
                let folder = folder_ask.clone();
                this_ask.update(cx, |bench, cx| {
                    if let Some(tab) = bench.settings_of(&folder) {
                        tab.confirm_remove = true;
                    }
                    bench.parts.redraw_stage(cx);
                });
            })
            .child(t!("Remove"))
            .into_any_element();
        setting_row(
            t!("Remove from Sikemux"),
            Some(forgets.into()),
            true,
            narrow,
            btn,
            cx,
        )
    };

    Some(if wide {
        div()
            .w_full()
            .min_w_0()
            .border_t(theme::border())
            .border_color(t.border)
            .py(px(10.))
            .flex()
            .items_start()
            .gap(px(GUTTER_GAP))
            .child(div().w(px(GUTTER_WIDTH)).flex_none())
            .child(div().flex_1().min_w_0().mx(px(-10.)).child(row))
            .into_any_element()
    } else {
        div()
            .w_full()
            .min_w_0()
            .border_t(theme::border())
            .border_color(t.border)
            .pt(px(8.))
            .mx(px(-10.))
            .child(row)
            .into_any_element()
    })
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

fn short_path(folder: &str) -> String {
    if let Ok(home) = std::env::var("HOME") {
        if let Some(rest) = folder.strip_prefix(&home) {
            return format!("~{rest}");
        }
    }
    folder.to_owned()
}

fn numbered(last: &SetupRun, failed: &SetupStep) -> Option<usize> {
    (last.steps.iter())
        .filter(|step| step.kind == StepKind::Create)
        .position(|step| std::ptr::eq(step, failed))
        .map(|at| at + 1)
}

fn means_hint(means: &LandedMeans) -> String {
    match (&means.history, means.chosen) {
        (Some(history), false) => history_words(history),
        (Some(history), true) => t!(
            "You chose this · {history}",
            history = history_words(history)
        ),
        (None, true) => t!("You chose this").to_owned(),
        (None, false) => t!("Read from the project's history once it has commits").to_owned(),
    }
}

fn history_words(history: &LandingHistory) -> String {
    let branch = &history.branch;
    match (history.means, history.count, history.of) {
        (Landed::Committed, 1, 1) => t!(
            "The one change so far was committed on {branch}",
            branch = branch
        ),
        (Landed::Committed, count, of) if count == of => t!(
            "All {of} of the last changes were committed on {branch}",
            of = of,
            branch = branch
        ),
        (Landed::Committed, count, of) => t!(
            "{count} of the last {of} changes were committed on {branch}",
            count = count,
            of = of,
            branch = branch
        ),
        (Landed::Pushed, 1, 1) => t!(
            "The one change so far was pushed straight to {branch}",
            branch = branch
        ),
        (Landed::Pushed, count, of) if count == of => t!(
            "All {of} of the last changes were pushed straight to {branch}",
            of = of,
            branch = branch
        ),
        (Landed::Pushed, count, of) => t!(
            "{count} of the last {of} changes were pushed straight to {branch}",
            count = count,
            of = of,
            branch = branch
        ),
        (Landed::Merged, 1, 1) => t!(
            "The one change so far was merged into {branch}",
            branch = branch
        ),
        (Landed::Merged, count, of) if count == of => t!(
            "All {of} of the last changes were merged into {branch}",
            of = of,
            branch = branch
        ),
        (Landed::Merged, count, of) => t!(
            "{count} of the last {of} changes were merged into {branch}",
            count = count,
            of = of,
            branch = branch
        ),
        (Landed::Unknown, 1, 1) => t!(
            "The one change so far was brought to {branch}",
            branch = branch
        ),
        (Landed::Unknown, count, of) if count == of => t!(
            "All {of} of the last changes were brought to {branch}",
            of = of,
            branch = branch
        ),
        (Landed::Unknown, count, of) => t!(
            "{count} of the last {of} changes were brought to {branch}",
            count = count,
            of = of,
            branch = branch
        ),
    }
}

fn done_chip(lands: Lands, means: Option<Landed>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let words = match (lands, means) {
        (Lands::Person, _) => t!("Done · ready to land · checks pass"),
        (Lands::Agents, Some(Landed::Committed)) => t!("Done · committed · checks pass"),
        (Lands::Agents, Some(Landed::Merged)) => t!("Done · merged · checks pass"),
        (Lands::Agents, _) => t!("Done · landed · checks pass"),
    };
    div()
        .h(px(24.))
        .px(SPACE_2)
        .min_w_0()
        .max_w_full()
        .overflow_hidden()
        .rounded(theme::radius_2())
        .bg(t.surface_hover.opacity(0.75))
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .text_size(theme::ui_text(TEXT_2XS_H))
        .text_color(t.text_secondary)
        .child(div().size(px(6.)).flex_none().rounded_full().bg(t.accent))
        .child(div().min_w_0().truncate().child(words))
        .into_any_element()
}

fn set_landing(
    bench: &mut Workbench,
    folder: String,
    landing: Landing,
    cx: &mut Context<Workbench>,
) {
    let asked = bench
        .target()
        .request_typed::<call::BoardSettings>(BoardSettingsParams {
            project: folder,
            landing: Some(landing),
            ..BoardSettingsParams::default()
        });
    bench.report(
        asked,
        t!("Who lands was not changed"),
        |bench, _, cx| bench.notify(toast::success(t!("Landing changed")), cx),
        cx,
    );
}

pub(super) fn sentence(when: &TriggerWhen, title: &str) -> String {
    let what = {
        let mut letters = title.trim().chars();
        let first = letters.next().unwrap_or_default();
        let rest: String = letters.collect();
        let shouting = rest.chars().next().is_some_and(char::is_uppercase);
        match shouting {
            true => format!("{first}{rest}"),
            false => format!("{}{rest}", first.to_lowercase()),
        }
    };
    let ends = what.ends_with(['.', '!', '?']);
    t!(
        "{when}, {what}{stop}",
        when = schedule(when),
        what = what,
        stop = if ends { "" } else { "." }
    )
}

fn schedule(when: &TriggerWhen) -> String {
    match when {
        TriggerWhen::Once { at } => t!(
            "On {day} at {time}",
            day = said::day(*at),
            time = clock_of(*at)
        ),
        TriggerWhen::Every { seconds } => every(*seconds),
        TriggerWhen::Daily { minute, weekdays } => {
            let at = format!("{}:{:02}", minute / 60, minute % 60);
            let mut days: Vec<u8> = weekdays.clone();
            days.sort_unstable();
            days.dedup();
            match days.as_slice() {
                [] => t!("Every day at {at}", at = at),
                [1, 2, 3, 4, 5] => t!("Every weekday at {at}", at = at),
                [0, 6] => t!("Every weekend at {at}", at = at),
                days => {
                    let names: Vec<&str> = (days.iter())
                        .filter_map(|day| {
                            WEEKDAYS
                                .get(usize::from(*day))
                                .copied()
                                .map(crate::i18n::tr)
                        })
                        .collect();
                    let named = match names.split_last() {
                        Some((last, [])) => (*last).to_owned(),
                        Some((last, rest)) => {
                            t!("{days} and {last}", days = rest.join(", "), last = last)
                        }
                        None => String::new(),
                    };
                    t!("Every {days} at {at}", days = named, at = at)
                }
            }
        }
        TriggerWhen::Webhook { .. } => t!("When its address is called").to_owned(),
        TriggerWhen::Ci { on } => t!("When CI on {branch} ends", branch = on),
        TriggerWhen::Mod { on } => t!("When {collection} changes", collection = on),
    }
}

fn every(seconds: u64) -> String {
    match seconds {
        604_800 => t!("Every week").to_owned(),
        86_400 => t!("Every day").to_owned(),
        3600 => t!("Every hour").to_owned(),
        s if s % 604_800 == 0 => t!("Every {count} weeks", count = s / 604_800),
        s if s % 86_400 == 0 => t!("Every {count} days", count = s / 86_400),
        s if s % 3600 == 0 => t!("Every {count} hours", count = s / 3600),
        s => match s.div_ceil(60) {
            1 => t!("Every minute").to_owned(),
            count => t!("Every {count} minutes", count = count),
        },
    }
}

fn clock_of(at: u64) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_millis_opt(at as i64)
        .single()
        .map(|at| at.format("%-H:%M").to_string())
        .unwrap_or_default()
}
