//! The language the app speaks and dictation; the folders the person keeps projects in, and how
//! deep each is searched; and when Sikemux tells the person something.

use std::path::PathBuf;

use gpui_kit::{
    div, px, Anchor, AnyElement, App, Context, Entity, IntoElement, ParentElement,
    PathPromptOptions, SharedString, Styled, Window,
};
use sikemux_view::prefs::PreferenceChange;
use sikemux_view::prefs::ProjectRoot;

use crate::icons::Icon;
use crate::settings::index::Page::General;
use crate::settings::index::{row, section, Entry};
use crate::settings::rows;
use crate::theme::{self, Tokens, SPACE_1H, SPACE_2, SPACE_4, TEXT_XS};
use crate::ui::{self, MenuRow};
use crate::workbench::Workbench;

/// What a search finds of the page's notifications, ranked after the shortcuts.
pub(in crate::settings) const NOTIFICATIONS: &[Entry] = &[
    section(
        General,
        "Notifications",
        "notification notify alert badge dock permission finished",
    ),
    row(
        General,
        "Notifications",
        "An agent needs you",
        "notify when an agent needs you notification alert badge dock question permission finished turn",
    ),
    row(
        General,
        "Notifications",
        "A goal makes progress",
        "notify when a goal moves notification goal steps slice landed finished eta slipped progress",
    ),
    row(
        General,
        "Notifications",
        "Test notification",
        "notification sound permission send try",
    ),
];

/// What a search finds on this page.
pub(in crate::settings) const ENTRIES: &[Entry] = &[
    section(General, "Basics", "language dictation"),
    row(
        General,
        "Basics",
        "Language",
        "language locale translation español deutsch français 中文 日本語 한국어 русский português",
    ),
    section(
        General,
        "Project folders",
        "repos repositories directories roots scan index picker depth levels deep",
    ),
    row(
        General,
        "Project folders",
        "Add folder",
        "add project folder browse root repos",
    ),
    row(
        General,
        "Project folders",
        "Also include this folder",
        "index the folder itself as a project scratch depth",
    ),
];

/// The deepest a folder's menu offers, unless the folder is already set deeper.
const OFFERED_DEPTH: u32 = 4;

/// How deep a folder is first searched once added.
const FIRST_DEPTH: u32 = 1;

pub struct Fields {
    language: rows::Choice,
}

pub(super) fn make(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    let fields = Fields {
        language: language(bench, window, cx),
    };
    super::change_pages(bench, cx, |pages, _| pages.general = Some(fields));
}

/// The languages offered, the system's first, and a choice that speaks the one picked.
fn language(bench: &Workbench, window: &mut Window, cx: &mut Context<Workbench>) -> rows::Choice {
    let languages = crate::i18n::LANGUAGES;
    let labels = [t!("Same as the system"), "English"]
        .into_iter()
        .chain(languages.iter().map(|language| language.name))
        .collect::<Vec<_>>();
    let chosen = match bench.preferences().language.as_deref() {
        None => 0,
        Some(code) => (languages.iter())
            .position(|language| language.code == code)
            .map_or(1, |at| at + 2),
    };
    rows::Choice::new(
        labels,
        chosen,
        move |bench, at, _| {
            let code = match at {
                0 => None,
                1 => Some("en".to_owned()),
                at => languages
                    .get(at - 2)
                    .map(|language| language.code.to_owned()),
            };
            crate::settings::set(bench, PreferenceChange::Language(code))
        },
        window,
        cx,
    )
}

/// Changes the list of project folders in the core.
fn change(bench: &Workbench, edit: impl FnOnce(&mut Vec<ProjectRoot>)) {
    let mut roots = bench.preferences().project_roots.clone();
    edit(&mut roots);
    crate::settings::set(bench, PreferenceChange::ProjectRoots(roots));
}

/// Changes the folder at `path`.
fn change_root(bench: &Workbench, path: &str, edit: impl FnOnce(&mut ProjectRoot)) {
    change(bench, |roots| {
        if let Some(root) = roots.iter_mut().find(|root| root.path == path) {
            edit(root)
        }
    })
}

/// Asks for a folder, and adds the one picked.
fn pick_folder(this: &Entity<Workbench>, window: &mut Window, cx: &mut App) {
    this.update(cx, |_, cx| {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |bench, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.first() else {
                return;
            };
            let path = path.to_string_lossy().into_owned();
            let _ = bench.update_in(cx, |bench, _, _| {
                change(bench, |roots| {
                    if !roots.iter().any(|root| root.path == path) {
                        roots.push(ProjectRoot {
                            path,
                            depth: FIRST_DEPTH,
                            self_index: false,
                        });
                    }
                })
            });
        })
        .detach();
    })
}

fn depth_label(depth: u32) -> String {
    match depth {
        0 => t!("This folder only").into(),
        1 => t!("1 level deep").into(),
        depth => t!("{count} levels deep", count = depth),
    }
}

/// The folder at `path` on this host, with a leading `~` spelled out.
fn on_disk(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), ui::path::this_home()) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => PathBuf::from(path),
    }
}

/// The button that says how deep a folder is searched, and a menu to change it.
fn depth_menu(root: &ProjectRoot, this: &Entity<Workbench>, cx: &App) -> impl IntoElement {
    let t = Tokens::get(cx);
    let shown = match (root.depth, root.self_index) {
        (0, _) | (_, false) => depth_label(root.depth),
        (depth, true) => t!("{depth} + this folder", depth = depth_label(depth)),
    };
    let trigger = ui::Button::new(
        SharedString::from(format!("root-depth-{}", root.path)),
        shown,
        ui::Variant::Outline,
    )
    .tooltip(t!("How deep to look for projects"))
    .trail(
        ui::icon(Icon::Chevron, 11.)
            .text_color(t.text_tertiary)
            .with_transformation(gpui_kit::Transformation::rotate(gpui_kit::radians(
                std::f32::consts::FRAC_PI_2,
            ))),
    );
    let (this, path, depth, itself) =
        (this.clone(), root.path.clone(), root.depth, root.self_index);
    ui::menu_button(
        SharedString::from(format!("root-depth-menu-{path}")),
        Anchor::BottomRight,
        trigger,
        move |mut popup, _, cx| {
            for offered in
                (0..=OFFERED_DEPTH.max(depth)).filter(|at| *at <= OFFERED_DEPTH || *at == depth)
            {
                let (this, path) = (this.clone(), path.clone());
                popup = popup.item(
                    MenuRow::new(depth_label(offered))
                        .chosen(offered == depth)
                        .item(cx)
                        .on_click(move |_, _, cx| {
                            this.update(cx, |bench, _| {
                                change_root(bench, &path, |root| {
                                    root.self_index = match (root.depth, offered) {
                                        (_, 0) => true,
                                        (0, _) => false,
                                        _ => root.self_index,
                                    };
                                    root.depth = offered;
                                })
                            })
                        }),
                );
            }
            if depth > 0 {
                let (this, path) = (this.clone(), path.clone());
                popup = popup.separator().item(
                    MenuRow::new(t!("Also include this folder"))
                        .chosen(itself)
                        .item(cx)
                        .on_click(move |_, _, cx| {
                            this.update(cx, |bench, _| {
                                change_root(bench, &path, |root| root.self_index = !itself)
                            })
                        }),
                );
            }
            popup
        },
    )
}

/// The folder's other actions: showing it in the file manager, and taking it off the list.
fn folder_menu(root: &ProjectRoot, this: &Entity<Workbench>) -> impl IntoElement {
    let (this, path) = (this.clone(), root.path.clone());
    let trigger = ui::IconButton::new(
        SharedString::from(format!("root-more-{path}")),
        Icon::More,
        t!("More"),
    );
    ui::menu_button(
        SharedString::from(format!("root-menu-{path}")),
        Anchor::BottomRight,
        trigger,
        move |popup, _, cx| {
            let (shown, removed, this) = (path.clone(), path.clone(), this.clone());
            popup
                .item(
                    MenuRow::new(crate::i18n::tr(ui::REVEAL))
                        .icon(Icon::Folder)
                        .item(cx)
                        .on_click(move |_, _, cx| cx.reveal_path(&on_disk(&shown))),
                )
                .separator()
                .item(
                    MenuRow::new(t!("Remove"))
                        .icon(Icon::Trash)
                        .danger(true)
                        .item(cx)
                        .on_click(move |_, _, cx| {
                            let path = removed.clone();
                            this.update(cx, |bench, _| {
                                change(bench, |roots| roots.retain(|root| root.path != path))
                            })
                        }),
                )
        },
    )
}

fn folder_row(root: &ProjectRoot, this: &Entity<Workbench>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let mark = ui::mark_box(28., ui::icon(Icon::Folder, 15.))
        .rounded(theme::radius_2())
        .bg(t.surface_raised)
        .border(theme::border())
        .border_color(t.border)
        .text_color(t.text_secondary)
        .into_any_element();
    let path = div()
        .truncate()
        .font_family(theme::mono_font())
        .text_size(theme::ui_text(TEXT_XS))
        .child(ui::path::tilde(
            &root.path,
            ui::path::this_home().as_deref(),
        ));
    let controls = div()
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .child(depth_menu(root, this, cx))
        .child(folder_menu(root, this));
    rows::row_parts(Some(mark), path, None, controls, cx).into_any_element()
}

fn add_folder(id: &'static str, this: &Entity<Workbench>) -> ui::Button {
    let this = this.clone();
    ui::Button::new(id, t!("Add folder"), ui::Variant::Outline)
        .icon(Icon::Plus)
        .on_click(move |_, window, cx| pick_folder(&this, window, cx))
}

/// What Project folders shows before there is one.
fn no_folders(this: &Entity<Workbench>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(SPACE_2)
        .px(SPACE_4)
        .pt(px(26.))
        .pb(px(28.))
        .child(
            ui::mark_box(32., ui::icon(Icon::Folder, 16.))
                .rounded(theme::radius_2())
                .bg(t.surface_raised)
                .border(theme::border())
                .border_color(t.border)
                .text_color(t.text_tertiary),
        )
        .child(
            div()
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(t.text_secondary)
                .child(t!("Add the folder your projects live in.")),
        )
        .child(div().pt(SPACE_1H).child(add_folder("root-add-first", this)))
        .into_any_element()
}

pub fn render(
    bench: &Workbench,
    pages: &super::State,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> Vec<AnyElement> {
    let Some(fields) = &pages.general else {
        return Vec::new();
    };
    let mac = cfg!(target_os = "macos");
    let basics = div()
        .child(rows::row(t!("Language"), None, fields.language.view(), cx))
        .children(mac.then(|| super::agents::dictation(bench, this, cx)));
    let roots = &bench.preferences().project_roots;
    let folders: AnyElement = match roots.is_empty() {
        true => no_folders(this, cx),
        false => div()
            .children(roots.iter().map(|root| folder_row(root, this, cx)))
            .into_any_element(),
    };
    vec![
        rows::section(n!("Basics"), None, None, lit("Basics"), basics, cx),
        rows::section_with(
            n!("Project folders"),
            (!roots.is_empty()).then(|| roots.len().to_string().into()),
            (!roots.is_empty()).then(|| add_folder("root-add", this).into_any_element()),
            None,
            lit("Project folders"),
            folders,
            cx,
        ),
        notifications(bench, lit, this, cx),
    ]
}

/// Whether Sikemux says when an agent needs the person, and a test of it.
fn notifications(
    bench: &Workbench,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let preferences = bench.preferences();
    let mac = cfg!(target_os = "macos");
    let body = div()
        .child(rows::row(
            t!("An agent needs you"),
            Some(t!("A question, a permission or a finished turn.")),
            rows::switch(
                "agent-notifications",
                PreferenceChange::AgentNotifications,
                preferences.agent_notifications,
                this,
            ),
            cx,
        ))
        .child(rows::row(
            t!("A goal makes progress"),
            Some(t!(
                "Updates from a longer job your agents work through in steps."
            )),
            rows::switch(
                "goal-notifications",
                PreferenceChange::GoalNotifications,
                preferences.goal_notifications,
                this,
            ),
            cx,
        ))
        .children(mac.then(|| super::agents::notch_sound(bench, this, cx)))
        .children(mac.then(|| super::agents::notch_nav(bench, this, cx)))
        .child(rows::row(
            t!("Test notification"),
            None,
            {
                let this = this.clone();
                ui::Button::new("notification-test", t!("Send"), ui::Variant::Outline).on_click(
                    move |_, _, cx| this.update(cx, |_, cx| crate::notifications::test(cx)),
                )
            },
            cx,
        ));
    rows::section(
        n!("Notifications"),
        None,
        None,
        lit("Notifications"),
        body,
        cx,
    )
}
