use std::path::{Path, PathBuf};

use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::switch::Switch;
use gpui_kit::{
    div, px, AnyElement, App, ClipboardItem, Context, Entity, FontWeight, InteractiveElement,
    IntoElement, ParentElement, SharedString, Styled,
};
use sikemux_calls::call;
use sikemux_calls::workspace::RemoveProjectParams;
use sikemux_view::prefs::PreferenceChange;

use super::layout::{match_row, setting_row, value_pill, value_row, GUTTER_GAP, GUTTER_WIDTH};
use crate::core::Target;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::playbook::{inherited_profile, PlaybookTab};
use crate::theme::{self, Tokens, SPACE_1, SPACE_1H, TEXT_XS};
use crate::toast;
use crate::ui::{select, Button, IconButton, Pick, Variant};
use crate::workbench::Workbench;

pub(super) fn general_group(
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
        let renamed = project
            .filter(|held| {
                bench.place() == Place::This && !held.space_home && held.cloning.is_none()
            })
            .map(|held| held.id.clone());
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
            .children(renamed.map(|id| {
                let this = this.clone();
                div().flex_none().child(
                    IconButton::new("home-set-rename-folder", Icon::Pencil, t!("Rename folder…"))
                        .small()
                        .on_click(move |_, window, cx| {
                            this.update(cx, |bench, cx| bench.rename_folder(&id, window, cx))
                        }),
                )
            }))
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
        let pinned_profile_id = project
            .browser_profile
            .as_ref()
            .map(|resolved| {
                (resolved.source == sikemux_view::browser_profiles::ProfileSource::Playbook)
                    .then(|| resolved.profile.id.clone())
            })
            .unwrap_or_else(|| {
                bench
                    .preferences()
                    .project_browser_profiles
                    .get(folder)
                    .cloned()
            });
        let (inherited_parent, inherited_name) = inherited_profile(bench, folder);
        let trigger = crate::browser_profiles::profile_picker_trigger(
            SharedString::from(format!("home-set-browser-profile-{}", project.id)),
            bench,
            this.downgrade(),
            crate::browser_profiles::PickerMode::Playbook {
                folder: folder.to_owned(),
                project_name: project.name.clone(),
                pinned_profile_id,
                inherited_name,
                inherited_parent,
            },
            gpui_kit::Anchor::TopRight,
            false,
        )
        .into_any_element();
        let hint = project.browser_profile.as_ref().map(|resolved| {
            let text: SharedString = match resolved.source {
                sikemux_view::browser_profiles::ProfileSource::Playbook => t!("pinned here").into(),
                sikemux_view::browser_profiles::ProfileSource::ParentProject => {
                    match resolved.source_label.as_deref() {
                        Some(parent) if !parent.is_empty() => {
                            format!("inherited from {parent}").into()
                        }
                        _ => t!("inherited from parent project").into(),
                    }
                }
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

    if match_row(query, "language servers lsp") {
        let on = crate::editor::language_servers_allowed(bench, folder);
        let (this_lsp, folder_lsp) = (this.clone(), folder.to_owned());
        let sw = Switch::new("home-set-lsp")
            .checked(on)
            .on_change(move |checked, window, cx| {
                let folder = folder_lsp.clone();
                let allowed = *checked;
                this_lsp.update(cx, |bench, cx| {
                    crate::editor::allow_language_servers(bench, folder, allowed, window, cx);
                });
            })
            .into_any_element();
        rows.push(setting_row(
            t!("Language servers"),
            Some(t!("Diagnostics, outline, and go-to-definition for open files.").into()),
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
pub(super) fn remove_footer(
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

fn short_path(folder: &str) -> String {
    if let Ok(home) = std::env::var("HOME") {
        if let Some(rest) = folder.strip_prefix(&home) {
            return format!("~{rest}");
        }
    }
    folder.to_owned()
}
