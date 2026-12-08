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
use sikemux_calls::playbook::{DismissGraduationParams, GraduateRuleParams};
use sikemux_calls::setup::{Outcome, SetupParams, SetupRun, SetupState, SetupStep, StepKind};
use sikemux_calls::triggers::{HoldTriggerParams, TriggerParams};
use sikemux_calls::workspace::RemoveProjectParams;
use sikemux_corekit::tasks::config::{ConfigError, ConfigLoad, WorktreeHook};
use sikemux_view::attention::{AttentionPolicy, OutboundBudgetRule, OutboundScope, OverflowMode};
use sikemux_view::chat::TriggerWhen;
use sikemux_view::playbook::{GraduationCandidate, Lands, Playbook, RunsAlone};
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
        "attention decision decks quiet hours always rings seen for me daily cap host-wide"
            .to_owned(),
        "outbound limits enabled email slack discord stable releases digest reject limit host-wide"
            .to_owned(),
        "trust graduate decide without asking".to_owned(),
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
        for candidate in &playbook.graduation_candidates {
            let hay = format!(
                "{} {} {}",
                candidate.proposed_rule, candidate.sample_question, candidate.picked_label
            )
            .to_lowercase();
            if hay.contains(query) {
                hits += 1;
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

    if let Some(attention_rows) = attention_group(bench, query, narrow_rows, this, cx) {
        groups.push(gutter_group(
            t!("Attention"),
            None,
            t!("Host-wide rules for when agents may reach you."),
            None,
            attention_rows,
            wide,
            groups.is_empty(),
            cx,
        ));
    }

    if let Some((outbound_action, outbound_rows)) =
        outbound_group(bench, query, narrow_rows, this, cx)
    {
        groups.push(gutter_group(
            t!("Outbound"),
            None,
            t!("Host-wide limits on what agents may send, and how often."),
            outbound_action,
            outbound_rows,
            wide,
            groups.is_empty(),
            cx,
        ));
    }

    if let Some(trust_rows) = trust_group(bench, playbook, folder, query, narrow_rows, this, cx) {
        groups.push(gutter_group(
            t!("Trust"),
            None,
            t!("What agents decide without asking."),
            None,
            trust_rows,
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
        let inherited_from = bench.shown().and_then(|view| {
            crate::spaces::inherited_parent_name(&view.workspace, project.into_iter())
        });
        let hint = inherited_from.map(|parent| t!("from {parent}", parent = parent).into());
        rows.push(setting_row(
            t!("Space"),
            hint,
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

fn current_attention_policy(bench: &Workbench) -> AttentionPolicy {
    bench
        .shown()
        .and_then(|view| view.attention.as_ref())
        .map(|snap| snap.policy.clone())
        .unwrap_or_default()
}

fn save_attention_policy(
    bench: &mut Workbench,
    policy: AttentionPolicy,
    saved_toast: String,
    cx: &mut Context<Workbench>,
) {
    let asked = bench
        .target()
        .request_typed::<call::SetAttentionPolicy>(policy);
    bench.report(
        asked,
        t!("Attention settings were not saved"),
        move |bench, _, cx| {
            bench.notify(toast::success(saved_toast.clone()), cx);
            bench.parts.redraw_stage(cx);
        },
        cx,
    );
}

fn fmt_minutes(mins: u16) -> String {
    let clamped = mins % (24 * 60);
    format!("{:02}:{:02}", clamped / 60, clamped % 60)
}

fn cycle_u16(current: u16, choices: &[u16]) -> u16 {
    if choices.is_empty() {
        return current;
    }
    let pos = choices.iter().position(|&c| c == current);
    match pos {
        Some(ix) => choices
            .get((ix + 1) % choices.len())
            .copied()
            .unwrap_or(current),
        None => choices.first().copied().unwrap_or(current),
    }
}

fn cycle_u32(current: u32, choices: &[u32]) -> u32 {
    if choices.is_empty() {
        return current;
    }
    let pos = choices.iter().position(|&c| c == current);
    match pos {
        Some(ix) => choices
            .get((ix + 1) % choices.len())
            .copied()
            .unwrap_or(current),
        None => choices.first().copied().unwrap_or(current),
    }
}

fn clickable_pill(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    mono: bool,
    on_click: impl Fn(&mut gpui_kit::Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let hover = t.surface_chosen;
    let ink = t.text_primary;
    BaseButton::new(id.into())
        .h(px(24.))
        .px(px(8.))
        .flex()
        .flex_none()
        .items_center()
        .rounded(theme::radius_2())
        .bg(t.surface_hover.opacity(0.75))
        .border(theme::border())
        .border_color(t.line_soft)
        .when(mono, |el| {
            el.font_family(theme::mono_font())
                .text_size(theme::ui_text(TEXT_2XS_H))
        })
        .when(!mono, |el| el.text_size(theme::ui_text(TEXT_XS)))
        .font_features(theme::tabular())
        .text_color(t.text_secondary)
        .hover(move |s| s.bg(hover).text_color(ink))
        .on_click(move |_, window, cx| on_click(window, cx))
        .child(label.into())
        .into_any_element()
}

fn quiet_word_pill(text: &str, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .h(px(24.))
        .px(px(4.))
        .flex()
        .flex_none()
        .items_center()
        .text_size(theme::ui_text(TEXT_2XS_H))
        .text_color(t.text_tertiary)
        .child(text.to_owned())
        .into_any_element()
}

fn attention_group(
    bench: &Workbench,
    query: &str,
    narrow: bool,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Option<Vec<AnyElement>> {
    let policy = current_attention_policy(bench);
    let mut rows = Vec::new();

    if match_row(query, "attention decision decks taste asks wait for a deck") {
        let d1 = policy.deck_windows_min.first().copied().unwrap_or(630);
        let d2 = policy.deck_windows_min.get(1).copied().unwrap_or(1050);
        let (this_1, pol_1) = (this.clone(), policy.clone());
        let p1 = clickable_pill(
            "home-att-deck-1",
            fmt_minutes(d1),
            true,
            move |_, cx| {
                let mut next = pol_1.clone();
                let next_d1 = cycle_u16(d1, &[630, 570, 690]);
                if let Some(slot) = next.deck_windows_min.first_mut() {
                    *slot = next_d1;
                } else {
                    next.deck_windows_min = vec![next_d1, d2];
                }
                let label = fmt_minutes(next_d1);
                this_1.update(cx, |bench, cx| {
                    save_attention_policy(
                        bench,
                        next,
                        t!("Morning deck set to {time}", time = label),
                        cx,
                    );
                });
            },
            cx,
        );
        let (this_2, pol_2) = (this.clone(), policy.clone());
        let p2 = clickable_pill(
            "home-att-deck-2",
            fmt_minutes(d2),
            true,
            move |_, cx| {
                let mut next = pol_2.clone();
                let next_d2 = cycle_u16(d2, &[1050, 990, 1110]);
                if let Some(slot) = next.deck_windows_min.get_mut(1) {
                    *slot = next_d2;
                } else {
                    next.deck_windows_min = vec![d1, next_d2];
                }
                let label = fmt_minutes(next_d2);
                this_2.update(cx, |bench, cx| {
                    save_attention_policy(
                        bench,
                        next,
                        t!("Evening deck set to {time}", time = label),
                        cx,
                    );
                });
            },
            cx,
        );
        rows.push(setting_row(
            t!("Decision decks"),
            Some(t!("Taste asks wait for a deck once daily cap is hit").into()),
            false,
            narrow,
            div()
                .flex()
                .items_center()
                .gap(SPACE_1)
                .child(p1)
                .child(p2)
                .into_any_element(),
            cx,
        ));
    }

    if match_row(query, "attention quiet hours held asks wait until morning") {
        let (this_sw, pol_sw) = (this.clone(), policy.clone());
        let sw = Switch::new("home-att-quiet-sw")
            .checked(policy.quiet_hours_enabled)
            .on_change(move |checked, _, cx| {
                let mut next = pol_sw.clone();
                next.quiet_hours_enabled = *checked;
                let msg = if *checked {
                    t!("Quiet hours enabled").to_owned()
                } else {
                    t!("Quiet hours paused").to_owned()
                };
                this_sw.update(cx, |bench, cx| save_attention_policy(bench, next, msg, cx));
            });
        let q1 = policy.quiet_hours_start_min;
        let q2 = policy.quiet_hours_end_min;
        let (this_q1, pol_q1) = (this.clone(), policy.clone());
        let p_start = clickable_pill(
            "home-att-q1",
            fmt_minutes(q1),
            true,
            move |_, cx| {
                let mut next = pol_q1.clone();
                next.quiet_hours_start_min = cycle_u16(q1, &[1380, 1320, 0]);
                let label = fmt_minutes(next.quiet_hours_start_min);
                this_q1.update(cx, |bench, cx| {
                    save_attention_policy(
                        bench,
                        next,
                        t!("Quiet hours start at {time}", time = label),
                        cx,
                    );
                });
            },
            cx,
        );
        let (this_q2, pol_q2) = (this.clone(), policy.clone());
        let p_end = clickable_pill(
            "home-att-q2",
            fmt_minutes(q2),
            true,
            move |_, cx| {
                let mut next = pol_q2.clone();
                next.quiet_hours_end_min = cycle_u16(q2, &[510, 450, 570, 360]);
                let label = fmt_minutes(next.quiet_hours_end_min);
                this_q2.update(cx, |bench, cx| {
                    save_attention_policy(
                        bench,
                        next,
                        t!("Quiet hours end at {time}", time = label),
                        cx,
                    );
                });
            },
            cx,
        );
        rows.push(setting_row(
            t!("Quiet hours"),
            Some(t!("Held asks wait until morning").into()),
            false,
            narrow,
            div()
                .flex()
                .items_center()
                .gap(SPACE_1)
                .child(p_start)
                .child(quiet_word_pill(t!("to"), cx))
                .child(p_end)
                .child(div().pl(SPACE_1).child(sw))
                .into_any_element(),
            cx,
        ));
    }

    if match_row(
        query,
        "attention always rings access do money over limit immediate",
    ) {
        let t = Tokens::get(cx);
        let chips = [t!("Access"), t!("Do"), t!("Money"), t!("Over limit")].map(|label| {
            div()
                .h(px(24.))
                .px(px(8.))
                .flex()
                .flex_none()
                .items_center()
                .rounded(theme::radius_2())
                .bg(t.surface_hover.opacity(0.75))
                .border(theme::border())
                .border_color(t.line_soft)
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(t.text_secondary)
                .child(label.to_owned())
        });
        rows.push(setting_row(
            t!("Always rings"),
            None,
            false,
            narrow,
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(SPACE_1)
                .children(chips)
                .into_any_element(),
            cx,
        ));
    }

    if match_row(query, "attention seen for me look asks auto fold") {
        let (this_seen, pol_seen) = (this.clone(), policy.clone());
        let sw = Switch::new("home-att-seen")
            .checked(policy.auto_fold_look)
            .on_change(move |checked, _, cx| {
                let mut next = pol_seen.clone();
                next.auto_fold_look = *checked;
                let msg = if *checked {
                    t!("Look asks are marked seen for you").to_owned()
                } else {
                    t!("Look asks wait for you").to_owned()
                };
                this_seen.update(cx, |bench, cx| save_attention_policy(bench, next, msg, cx));
            });
        rows.push(setting_row(
            t!("Seen for me"),
            Some(t!("Look asks are marked seen").into()),
            false,
            narrow,
            sw.into_any_element(),
            cx,
        ));
    }

    if match_row(query, "attention daily cap taste asks roll over") {
        let cap = policy.daily_taste_cap;
        let (this_cap, pol_cap) = (this.clone(), policy.clone());
        let pill = clickable_pill(
            "home-att-cap",
            cap.to_string(),
            true,
            move |_, cx| {
                let mut next = pol_cap.clone();
                next.daily_taste_cap = cycle_u32(cap, &[12, 8, 16, 20]);
                let v = next.daily_taste_cap;
                this_cap.update(cx, |bench, cx| {
                    save_attention_policy(
                        bench,
                        next,
                        t!("Daily cap set to {count}", count = v),
                        cx,
                    );
                });
            },
            cx,
        );
        rows.push(setting_row(
            t!("Daily cap"),
            Some(t!("Taste asks a day, the rest roll over").into()),
            false,
            narrow,
            pill,
            cx,
        ));
    }

    (!rows.is_empty()).then_some(rows)
}

struct OutboundChannelSpec {
    id: &'static str,
    fallback_id: &'static str,
    scope: OutboundScope,
    target_pattern: &'static str,
    icon: Icon,
    name: &'static str,
    hint: &'static str,
    presets: &'static [(u32, u64)],
}

const OUTBOUND_CHANNELS: [OutboundChannelSpec; 4] = [
    OutboundChannelSpec {
        id: "channel:email",
        fallback_id: "default:recipient",
        scope: OutboundScope::Recipient,
        target_pattern: "email:*",
        icon: Icon::Gmail,
        name: n!("Email"),
        hint: n!("to one contact"),
        presets: &[(5, 86_400), (2, 86_400), (10, 86_400), (1, 86_400)],
    },
    OutboundChannelSpec {
        id: "channel:slack",
        fallback_id: "default:channel",
        scope: OutboundScope::Channel,
        target_pattern: "slack:*",
        icon: Icon::Slack,
        name: n!("Slack"),
        hint: n!("in one channel"),
        presets: &[(20, 86_400), (5, 3600), (10, 3600), (50, 86_400)],
    },
    OutboundChannelSpec {
        id: "channel:discord",
        fallback_id: "default:channel",
        scope: OutboundScope::Channel,
        target_pattern: "discord:*",
        icon: Icon::Discord,
        name: n!("Discord"),
        hint: n!("in one channel"),
        presets: &[(20, 86_400), (5, 3600), (10, 3600), (50, 86_400)],
    },
    OutboundChannelSpec {
        id: "default:release",
        fallback_id: "default:release",
        scope: OutboundScope::Release,
        target_pattern: "*",
        icon: Icon::Rocket,
        name: n!("Stable releases"),
        hint: "",
        presets: &[(1, 72 * 3600), (1, 48 * 3600), (1, 24 * 3600)],
    },
];

fn fmt_rate(max_sends: u32, window_secs: u64) -> String {
    if window_secs == 3600 {
        t!("{count} an hour", count = max_sends)
    } else if window_secs == 86_400 {
        t!("{count} a day", count = max_sends)
    } else if window_secs.is_multiple_of(3600) {
        t!(
            "{count} in {hours} h",
            count = max_sends,
            hours = window_secs / 3600
        )
    } else {
        t!("{count} / {secs} s", count = max_sends, secs = window_secs)
    }
}

fn find_outbound_rule(policy: &AttentionPolicy, spec: &OutboundChannelSpec) -> OutboundBudgetRule {
    if let Some(rule) = policy.outbound_rules.iter().find(|r| r.id == spec.id) {
        return rule.clone();
    }
    if let Some(rule) = policy
        .outbound_rules
        .iter()
        .find(|r| r.id == spec.fallback_id)
    {
        let mut cloned = rule.clone();
        cloned.id = spec.id.to_owned();
        cloned.scope = spec.scope;
        cloned.target_pattern = spec.target_pattern.to_owned();
        return cloned;
    }
    let (max_sends, window_secs) = spec.presets.first().copied().unwrap_or((1, 86_400));
    OutboundBudgetRule {
        id: spec.id.to_owned(),
        scope: spec.scope,
        target_pattern: spec.target_pattern.to_owned(),
        max_sends,
        window_secs,
        bundle_window_secs: (spec.scope == OutboundScope::Channel).then_some(30 * 60),
        release_cooldown_secs: (spec.scope == OutboundScope::Release).then_some(window_secs),
        overflow: OverflowMode::HoldForPersonCall,
    }
}

fn upsert_outbound_rule(policy: &mut AttentionPolicy, rule: OutboundBudgetRule) {
    if let Some(existing) = policy.outbound_rules.iter_mut().find(|r| r.id == rule.id) {
        *existing = rule;
    } else {
        policy.outbound_rules.push(rule);
    }
}

fn outbound_group(
    bench: &Workbench,
    query: &str,
    narrow: bool,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Option<(Option<AnyElement>, Vec<AnyElement>)> {
    let policy = current_attention_policy(bench);
    let t = Tokens::get(cx).clone();
    let mut rows = Vec::new();

    if match_row(
        query,
        "outbound limits enabled toggle host-wide external sends caps",
    ) {
        let (this_sw, pol_sw) = (this.clone(), policy.clone());
        let sw = Switch::new("home-out-enabled-sw")
            .checked(policy.outbound_budget_enabled)
            .on_change(move |checked, _, cx| {
                let mut next = pol_sw.clone();
                next.outbound_budget_enabled = *checked;
                let msg = if *checked {
                    t!("Outbound limits enabled").to_owned()
                } else {
                    t!("Outbound limits paused").to_owned()
                };
                this_sw.update(cx, |bench, cx| save_attention_policy(bench, next, msg, cx));
            });
        rows.push(setting_row(
            t!("Outbound limits"),
            Some(t!("Applies across all projects on this host").into()),
            false,
            narrow,
            sw.into_any_element(),
            cx,
        ));
    }

    for (ix, spec) in OUTBOUND_CHANNELS.iter().enumerate() {
        let name = crate::i18n::tr(spec.name);
        let hint = if spec.hint.is_empty() {
            None
        } else {
            Some(crate::i18n::tr(spec.hint))
        };
        let hay = format!("outbound limit {} {}", name, hint.unwrap_or(""));
        if !match_row(query, &hay) {
            continue;
        }
        let rule = find_outbound_rule(&policy, spec);
        let rate_label = fmt_rate(rule.max_sends, rule.window_secs);
        let (this_rate, pol_rate, rule_rate) = (this.clone(), policy.clone(), rule.clone());
        let presets = spec.presets;
        let rate_pill = clickable_pill(
            SharedString::from(format!("home-out-rate-{ix}")),
            rate_label,
            false,
            move |_, cx| {
                let mut next = pol_rate.clone();
                let mut updated = rule_rate.clone();
                let pos = presets
                    .iter()
                    .position(|&(m, w)| m == updated.max_sends && w == updated.window_secs);
                let (next_m, next_w) = match pos {
                    Some(i) if !presets.is_empty() => presets
                        .get((i + 1) % presets.len())
                        .copied()
                        .unwrap_or((updated.max_sends, updated.window_secs)),
                    _ => presets
                        .first()
                        .copied()
                        .unwrap_or((updated.max_sends, updated.window_secs)),
                };
                updated.max_sends = next_m;
                updated.window_secs = next_w;
                if updated.scope == OutboundScope::Release {
                    updated.release_cooldown_secs = Some(next_w);
                }
                let text = fmt_rate(next_m, next_w);
                upsert_outbound_rule(&mut next, updated);
                this_rate.update(cx, |bench, cx| {
                    save_attention_policy(bench, next, t!("Set to {rate}", rate = text), cx);
                });
            },
            cx,
        );
        let over_label = match rule.overflow {
            OverflowMode::BundleIntoDigest => t!("digest"),
            OverflowMode::RejectWithBackoff => t!("reject"),
            OverflowMode::HoldForPersonCall | OverflowMode::Unknown => t!("ask me"),
        };
        let (this_over, pol_over, rule_over) = (this.clone(), policy.clone(), rule.clone());
        let over_pill = clickable_pill(
            SharedString::from(format!("home-out-over-{ix}")),
            over_label,
            false,
            move |_, cx| {
                let mut next = pol_over.clone();
                let mut updated = rule_over.clone();
                let next_mode = match updated.overflow {
                    OverflowMode::HoldForPersonCall | OverflowMode::Unknown => {
                        OverflowMode::BundleIntoDigest
                    }
                    OverflowMode::BundleIntoDigest => OverflowMode::RejectWithBackoff,
                    OverflowMode::RejectWithBackoff => OverflowMode::HoldForPersonCall,
                };
                updated.overflow = next_mode;
                let text = match next_mode {
                    OverflowMode::BundleIntoDigest => t!("digest"),
                    OverflowMode::RejectWithBackoff => t!("reject"),
                    OverflowMode::HoldForPersonCall | OverflowMode::Unknown => t!("ask me"),
                };
                upsert_outbound_rule(&mut next, updated);
                this_over.update(cx, |bench, cx| {
                    save_attention_policy(
                        bench,
                        next,
                        t!("Overflow set to {mode}", mode = text),
                        cx,
                    );
                });
            },
            cx,
        );
        let controls = div()
            .flex()
            .items_center()
            .gap(SPACE_1)
            .child(rate_pill)
            .child(quiet_word_pill(t!("then"), cx))
            .child(over_pill)
            .into_any_element();
        let row = div()
            .w_full()
            .min_w_0()
            .min_h(px(34.))
            .overflow_hidden()
            .px(px(10.))
            .py(px(4.))
            .when(!policy.outbound_budget_enabled, |el| el.opacity(0.5))
            .flex()
            .items_center()
            .gap(SPACE_2H)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .min_w_0()
                    .when(hint.is_none() || narrow, |el| el.flex_1())
                    .child(ui::picture(spec.icon, 15., t.text_secondary))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(theme::ui_text(TEXT_SM))
                            .text_color(t.text_primary)
                            .child(name.to_owned()),
                    ),
            )
            .when(!narrow, |el| {
                el.children(hint.map(|h| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(theme::ui_text(TEXT_2XS_H))
                        .text_color(t.text_tertiary)
                        .child(h.to_owned())
                }))
            })
            .child(div().flex_none().child(controls))
            .into_any_element();
        rows.push(row);
    }

    if rows.is_empty() {
        return None;
    }

    let defaults = sikemux_view::attention::default_outbound_rules();
    let reset_btn = (policy.outbound_rules != defaults).then(|| {
        let (this_reset, pol_reset) = (this.clone(), policy.clone());
        Button::new(
            "home-out-reset-limits",
            t!("Reset defaults"),
            Variant::Ghost,
        )
        .sized(24., 8., 11.5)
        .on_click(move |_, _, cx| {
            let mut next = pol_reset.clone();
            next.outbound_rules = sikemux_view::attention::default_outbound_rules();
            this_reset.update(cx, |bench, cx| {
                save_attention_policy(
                    bench,
                    next,
                    t!("Outbound limits reset to defaults").to_owned(),
                    cx,
                );
            });
        })
        .into_any_element()
    });

    Some((reset_btn, rows))
}

fn trust_group(
    bench: &Workbench,
    playbook: Option<&Playbook>,
    folder: &str,
    query: &str,
    narrow: bool,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Option<Vec<AnyElement>> {
    let mut rows = Vec::new();
    let policy = current_attention_policy(bench);

    if let Some(playbook) = playbook {
        for candidate in &playbook.graduation_candidates {
            let hay = format!(
                "trust graduate {} {} {}",
                candidate.proposed_rule, candidate.sample_question, candidate.picked_label
            );
            if !match_row(query, &hay) {
                continue;
            }
            rows.push(graduation_offer_row(candidate, folder, this, cx));
        }

        let delegated: Vec<&sikemux_view::playbook::Entry> = playbook
            .rules
            .iter()
            .filter(|entry| !entry.knowledge && !entry.stale)
            .take(5)
            .collect();
        for (ix, entry) in delegated.into_iter().enumerate() {
            if !match_row(query, &format!("trust rule {}", entry.text)) {
                continue;
            }
            let this_open = this.clone();
            let folder_open = folder.to_owned();
            let entry_id = entry.id;
            let open_btn = Button::new(
                SharedString::from(format!("home-trust-rule-{ix}")),
                t!("View rule"),
                Variant::Ghost,
            )
            .sized(24., 8., 11.5)
            .on_click(move |_, window, cx| {
                let folder = folder_open.clone();
                this_open.update(cx, |bench, cx| {
                    bench.set_playbook_tab(&folder, super::Tab::Memory, cx);
                    bench.open_memory_entry(&folder, entry_id, false, window, cx);
                });
            })
            .into_any_element();
            rows.push(setting_row(
                entry.text.clone(),
                None,
                false,
                narrow,
                open_btn,
                cx,
            ));
        }
    }

    if match_row(query, "trust auto graduate picks match threshold decide") {
        let min_picks = policy.auto_graduate_min_picks;
        let match_pct = policy.auto_graduate_min_match_pct;
        let (this_thr, pol_thr) = (this.clone(), policy.clone());
        let pill = clickable_pill(
            "home-trust-min-picks",
            t!("{count} picks", count = min_picks),
            true,
            move |_, cx| {
                let mut next = pol_thr.clone();
                next.auto_graduate_min_picks = cycle_u32(min_picks, &[8, 5, 12, 16]);
                let n = next.auto_graduate_min_picks;
                this_thr.update(cx, |bench, cx| {
                    save_attention_policy(
                        bench,
                        next,
                        t!("Graduation threshold set to {count} picks", count = n),
                        cx,
                    );
                });
            },
            cx,
        );
        rows.push(setting_row(
            t!("Offer to delegate"),
            Some(t!("After matching picks at {pct}% agreement", pct = match_pct).into()),
            false,
            narrow,
            pill,
            cx,
        ));
    }

    (!rows.is_empty()).then_some(rows)
}

fn graduation_offer_row(
    candidate: &GraduationCandidate,
    folder: &str,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let sub = t!(
        "Your last {matches} of {total} picks matched ({pct}%), {overrules} overruled.",
        matches = candidate.matches,
        total = candidate.total,
        pct = candidate.match_pct,
        overrules = candidate.overrules
    );
    let (this_no, folder_no, id_no) = (this.clone(), folder.to_owned(), candidate.id.clone());
    let keep_btn = Button::new(
        SharedString::from(format!("home-grad-no-{}", candidate.id)),
        t!("Keep asking"),
        Variant::Ghost,
    )
    .sized(26., 10., 12.)
    .on_click(move |_, _, cx| {
        let (folder, id) = (folder_no.clone(), id_no.clone());
        this_no.update(cx, |bench, cx| {
            let asked = bench
                .target()
                .request_typed::<call::DismissGraduationCandidate>(DismissGraduationParams {
                    project: folder.clone(),
                    candidate_id: id,
                });
            bench.report(
                asked,
                t!("Could not dismiss graduation offer"),
                move |bench, playbook, cx| {
                    bench.apply_playbook(&folder, playbook, cx);
                    bench.notify(toast::info(t!("Kept with you")), cx);
                },
                cx,
            );
        });
    });

    let (this_yes, folder_yes, id_yes) = (this.clone(), folder.to_owned(), candidate.id.clone());
    let yes_btn = Button::new(
        SharedString::from(format!("home-grad-yes-{}", candidate.id)),
        t!("Let @Chief decide"),
        Variant::Primary,
    )
    .sized(26., 10., 12.)
    .on_click(move |_, _, cx| {
        let (folder, id) = (folder_yes.clone(), id_yes.clone());
        this_yes.update(cx, |bench, cx| {
            let asked =
                bench
                    .target()
                    .request_typed::<call::GraduatePlaybookRule>(GraduateRuleParams {
                        project: folder.clone(),
                        candidate_id: id,
                        rule_text: None,
                    });
            bench.report(
                asked,
                t!("Could not graduate rule"),
                move |bench, playbook, cx| {
                    bench.apply_playbook(&folder, playbook, cx);
                    bench.notify(toast::success(t!("Graduated to Playbook")), cx);
                },
                cx,
            );
        });
    });

    div()
        .mx(px(10.))
        .my(px(8.))
        .p(px(12.))
        .rounded(theme::radius_3())
        .border(theme::border())
        .border_color(Hsla {
            a: 0.35,
            ..t.accent
        })
        .bg(Hsla {
            a: 0.08,
            ..t.accent
        })
        .flex()
        .flex_wrap()
        .items_center()
        .gap(SPACE_2)
        .child(
            div()
                .flex_1()
                .min_w(px(200.))
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(theme::ui_text(TEXT_SM))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(candidate.proposed_rule.clone()),
                )
                .child(
                    div()
                        .text_size(theme::ui_text(TEXT_2XS_H))
                        .text_color(t.text_tertiary)
                        .child(sub),
                ),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .child(keep_btn)
                .child(yes_btn),
        )
        .into_any_element()
}
