//! The Files page around its tree: whose folders it shows and their branches, the repositories
//! this host has no copy of, and what it says with nothing to show.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::StatefulInteractiveElement;
use sikemux_calls::git::call as git_call;
use sikemux_view::workspace::{AttachedRepo, ProjectInfo};

use super::*;
use crate::org_projects::{self, Access};
use crate::theme::TEXT_2XS;
use crate::ui::{Button, MenuRow, Variant};

/// The group a root row's hover shows its terminal button by.
pub(super) const ROW: &str = "file-root-row";

const ELSEWHERE_ROWS: f32 = 8.;

/// The branch the repository at `root` is on and how many files changed in it, as far as the
/// core has said.
fn git_of(bench: &Workbench, root: &Path) -> Option<(String, usize)> {
    if let Some(repo) = (bench.git_repos())
        .and_then(|repos| repos.iter().find(|repo| Path::new(&repo.path) == root))
    {
        return Some((repo.branch.clone(), repo.changes));
    }
    let main = bench.git_repo().filter(|repo| Path::new(repo) == root);
    let status = bench.feeds.in_front().git_status.as_ref()?.as_ref().ok()?;
    main.map(|_| (status.branch.clone(), status.files.len()))
}

fn branch(name: String, cx: &App) -> gpui_kit::Div {
    let t = Tokens::get(cx);
    div()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(4.))
        .text_color(t.text_tertiary)
        .child(ui::icon(Icon::Git, 11.).flex_none())
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(TEXT_2XS))
                .child(name),
        )
}

/// The page's one-line header: the project's only folder with its branch and how much changed
/// there, or the project's name over several, then what can be done in the tree.
pub(super) fn header(bench: &Workbench, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let tree = &bench.files;
    let project = bench.project().map(|project| project.name.clone());
    let only = tree.main_root().filter(|_| tree.flat());
    let name = only
        .map(ui::path::file_name)
        .or(project)
        .unwrap_or_else(|| t!("files").to_owned());
    let git = only
        .and_then(|root| git_of(bench, root))
        .filter(|(branch, _)| !branch.is_empty());
    let action = |id: &'static str, glyph: Icon, label: &'static str| {
        IconButton::new(id, glyph, label).small()
    };
    let actions = (!tree.roots.is_empty()).then(|| {
        div()
            .flex_none()
            .flex()
            .gap(SPACE_0)
            .opacity(0.6)
            .child(
                action("files-find", Icon::Search, t!("Find a file")).on_click(|_, window, cx| {
                    crate::keymap::dispatch(crate::workbench::actions::OpenFile::ID, window, cx)
                }),
            )
            .child(
                action("files-new", Icon::FilePlus, t!("New file")).on_click(
                    cx.listener(|bench, _, window, cx| bench.name_new_entry(false, window, cx)),
                ),
            )
            .child(
                action("files-new-folder", Icon::FolderPlus, t!("New folder")).on_click(
                    cx.listener(|bench, _, window, cx| bench.name_new_entry(true, window, cx)),
                ),
            )
            .child(
                action("files-collapse", Icon::CollapseAll, t!("Collapse folders")).on_click(
                    cx.listener(|bench, _, _, cx| {
                        bench.files.collapse_all();
                        bench.parts.redraw(&bench.parts.agents, cx);
                    }),
                ),
            )
    });
    div()
        .flex_none()
        .min_h(px(34.))
        .pt(SPACE_1H)
        .pr(SPACE_1H)
        .pb(SPACE_1H)
        .pl(SPACE_2H)
        .flex()
        .items_center()
        .justify_between()
        .gap(SPACE_2)
        .child(
            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(
                    ui::text(name.to_uppercase(), TEXT_3XS, FontWeight::SEMIBOLD)
                        .min_w_0()
                        .truncate()
                        .letter_spacing(0.08)
                        .text_color(t.text_tertiary),
                )
                .children(git.map(|(name, changes)| {
                    branch(name, cx).children((changes > 0).then(|| {
                        ui::text(changes.to_string(), TEXT_2XS, FontWeight::MEDIUM)
                            .flex_none()
                            .text_color(t.git_modified)
                    }))
                })),
        )
        .children(actions)
        .into_any_element()
}

/// The end of a folder's own row: its branch and a dot while something changed there, which give
/// way to a button for a terminal under the pointer.
pub(super) fn tail(
    bench: &Workbench,
    path: &Path,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let t = Tokens::get(cx).clone();
    let git = git_of(bench, path);
    let dirty = git.as_ref().is_some_and(|(_, changes)| *changes > 0);
    let opens = path.to_owned();
    let terminal = IconButton::new(
        SharedString::from(format!("root-terminal-{}", path.display())),
        Icon::Terminal,
        t!("Open terminal here"),
    )
    .small()
    .on_click(cx.listener(move |bench, _, _, cx| {
        cx.stop_propagation();
        bench.new_terminal_at(&opens, cx);
    }));
    let terminal = bench.runs_processes().then_some(terminal);
    let said = div()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(5.))
        .group_hover(ROW, |said| said.invisible())
        .children(
            git.filter(|(name, _)| !name.is_empty())
                .map(|(name, _)| branch(name, cx).max_w(px(110.))),
        )
        .children(dirty.then(|| {
            ui::text("●", 7., FontWeight::NORMAL)
                .flex_none()
                .text_color(t.git_modified)
        }));
    Some(
        div()
            .relative()
            .flex_none()
            .min_w(px(20.))
            .h_full()
            .ml_auto()
            .pl(SPACE_2)
            .flex()
            .items_center()
            .justify_end()
            .child(said)
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right(px(-3.))
                    .flex()
                    .items_center()
                    .invisible()
                    .group_hover(ROW, |button| button.visible())
                    .children(terminal),
            )
            .into_any_element(),
    )
}

/// What the page says in place of its tree: that the project has no folder on this host, or that
/// its only one holds nothing yet. `count` is how many rows the tree would draw.
pub(super) fn empty(
    bench: &Workbench,
    count: usize,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let tree = &bench.files;
    let project = bench.project()?;
    let bare = tree.roots.is_empty();
    let hollow = count == 0
        && tree.flat()
        && !project.has_repos()
        && tree
            .main_root()
            .is_some_and(|root| tree.listed.contains_key(root));
    if !bare && !hollow {
        return None;
    }
    let away = org_projects::elsewhere(project).next().is_some();
    let gettable =
        away && project.cloning.is_none() && !project.space_home && !Access::of(project).ended();
    let (title, why) = if project.cloning.is_some() {
        (
            t!("Cloning…"),
            t!("Files show here once the repository is down."),
        )
    } else if away {
        (
            t!("The code isn't on this host yet"),
            if gettable {
                t!("Get it to browse and edit its files here.")
            } else {
                t!("Its files show here once a repository is.")
            },
        )
    } else if bare {
        (
            t!("No folder in this project"),
            t!("Attach a folder or a repository to browse its files here."),
        )
    } else {
        (
            t!("This folder is empty"),
            t!("Make a file here, or attach another folder or a repository."),
        )
    };
    let mut state = ui::EmptyState::new(Icon::Folder, title).why(why);
    if gettable {
        let project = project.clone();
        state = state.action(
            Button::new("files-get-code", t!("Get the code…"), Variant::Outline)
                .icon(Icon::Download)
                .on_click(cx.listener(move |bench, _, _, cx| bench.choose_code(&project, cx))),
        );
    } else if attaches(bench, project) {
        let (folders, repos) = (project.id.clone(), project.id.clone());
        state = state.action(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(SPACE_1H)
                .child(
                    Button::new(
                        "files-attach-folder",
                        t!("Attach folder…"),
                        Variant::Outline,
                    )
                    .icon(Icon::FolderPlus)
                    .on_click(
                        cx.listener(move |bench, _, _, cx| bench.choose_folders(&folders, cx)),
                    ),
                )
                .child(
                    Button::new(
                        "files-attach-repos",
                        t!("Attach repositories…"),
                        Variant::Ghost,
                    )
                    .icon(Icon::Git)
                    .on_click(cx.listener(move |bench, _, _, cx| bench.choose_repos(&repos, cx))),
                ),
        );
    }
    Some(
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .child(state.filling())
            .into_any_element(),
    )
}

/// Whether folders of this host can be added to `project` from here.
fn attaches(bench: &Workbench, project: &ProjectInfo) -> bool {
    bench.place() == Place::This
        && !project.space_home
        && project.cloning.is_none()
        && Access::of(project) == Access::Open
}

/// What the repositories this host has no copy of are listed under.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Under {
    Files,
    Changes,
}

impl Under {
    fn name(self) -> &'static str {
        match self {
            Under::Files => "files",
            Under::Changes => "git",
        }
    }
}

/// The repositories this host has no copy of, folded to one line under the tree or the changes
/// until opened.
pub(crate) fn elsewhere(
    bench: &Workbench,
    under: Under,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let project = bench.project()?;
    let away: Vec<AttachedRepo> = org_projects::elsewhere(project).cloned().collect();
    if away.is_empty() {
        return None;
    }
    let t = Tokens::get(cx).clone();
    let open = match under {
        Under::Files => bench.files.elsewhere_open,
        Under::Changes => bench.git.elsewhere_open,
    };
    let name = under.name();
    let head = BaseButton::new(SharedString::from(format!("{name}-elsewhere")))
        .accessibility_label(t!("Not on this host"))
        .w_full()
        .h(px(theme::dense(ROW_HEIGHT)))
        .px(SPACE_1)
        .flex()
        .items_center()
        .justify_start()
        .gap(px(5.))
        .rounded(theme::radius_2())
        .text_size(theme::ui_text(TEXT_XS))
        .text_color(t.text_tertiary)
        .hover(move |style| style.bg(t.surface_hover).text_color(t.text_secondary))
        .on_click(cx.listener(move |bench, _, _, cx| match under {
            Under::Files => {
                bench.files.elsewhere_open = !bench.files.elsewhere_open;
                bench.parts.redraw(&bench.parts.agents, cx);
            }
            Under::Changes => {
                bench.git.elsewhere_open = !bench.git.elsewhere_open;
                bench.parts.redraw_stage(cx);
            }
        }))
        .child(motion::turn(
            format!("{name}-elsewhere-chevron"),
            motion::fold_angle(open),
            motion::TREE_FOLD,
            ui::icon(Icon::Chevron, 11.).text_color(t.text_disabled),
        ))
        .child(t!("Not on this host ({count})", count = away.len()));
    let rows = open.then(|| {
        let rows: Vec<AnyElement> = away
            .iter()
            .enumerate()
            .map(|(index, repo)| away_row(bench, project, repo, under, index, cx))
            .collect();
        div()
            .id(SharedString::from(format!("{name}-elsewhere-rows")))
            .max_h(px(theme::dense(ROW_HEIGHT) * ELSEWHERE_ROWS))
            .overflow_y_scroll()
            .children(rows)
    });
    Some(
        div()
            .flex_none()
            .mx(SPACE_1H)
            .py(SPACE_1)
            .border_t(theme::border())
            .border_color(t.border)
            .children(ui::spot(|| format!("{name}-elsewhere")))
            .child(head)
            .children(rows)
            .into_any_element(),
    )
}

fn away_row(
    bench: &Workbench,
    project: &ProjectInfo,
    repo: &AttachedRepo,
    under: Under,
    index: usize,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let group = SharedString::from(format!("{}-away-{index}", under.name()));
    let arriving = bench.repo_arriving(&project.id, &repo.id);
    let end = if arriving {
        ui::text(t!("Cloning…"), TEXT_2XS, FontWeight::NORMAL)
            .flex_none()
            .text_color(t.text_tertiary)
            .into_any_element()
    } else {
        let clone = {
            let (project, repo) = (project.clone(), repo.clone());
            cx.listener(move |bench, _: &ClickEvent, _, cx| {
                let repo = AttachedRepo {
                    suggested_local_path: None,
                    ..repo.clone()
                };
                bench.get_repos(bench.place(), &project, vec![repo], cx)
            })
        };
        let link = {
            let (project, repo) = (project.clone(), repo.clone());
            cx.listener(
                move |bench, _: &ClickEvent, _, cx| match repo.suggested_local_path {
                    Some(_) => bench.get_repos(bench.place(), &project, vec![repo.clone()], cx),
                    None => bench.link_repo_folder(&project, &repo, cx),
                },
            )
        };
        let links = repo.suggested_local_path.is_some() || bench.place() == Place::This;
        let link_label = match repo.suggested_local_path {
            Some(_) => t!("Link"),
            None => t!("Link folder…"),
        };
        div()
            .flex_none()
            .flex()
            .invisible()
            .group_hover(group.clone(), |buttons| buttons.visible())
            .when(!Access::of(project).ended(), |buttons| {
                buttons
                    .child(
                        Button::new(
                            SharedString::from(format!("{}-away-clone-{index}", under.name())),
                            t!("Clone"),
                            Variant::Ghost,
                        )
                        .sized(20., 6., TEXT_2XS)
                        .on_click(clone),
                    )
                    .children(links.then(|| {
                        Button::new(
                            SharedString::from(format!("{}-away-link-{index}", under.name())),
                            link_label,
                            Variant::Ghost,
                        )
                        .sized(20., 6., TEXT_2XS)
                        .on_click(link)
                    }))
            })
            .into_any_element()
    };
    div()
        .id(group.clone())
        .group(group)
        .w_full()
        .h(px(theme::dense(ROW_HEIGHT)))
        .pl(px(20.))
        .pr(SPACE_1)
        .flex()
        .items_center()
        .gap(px(5.))
        .rounded(theme::radius_2())
        .text_size(theme::ui_text(TEXT_XS))
        .text_color(t.text_tertiary)
        .hover(move |style| style.bg(t.surface_hover))
        .children(ui::spot(|| format!("{}-away-{}", under.name(), repo.name)))
        .child(ui::icon(Icon::Git, 12.).flex_none())
        .child(div().flex_1().min_w_0().truncate().child(repo.name.clone()))
        .child(end)
        .into_any_element()
}

/// The tree's menu: of the row last right-clicked, of the project's only folder, or of the whole
/// project where it has several.
pub(super) fn menu(popup: PopupMenu, this: &WeakEntity<Workbench>, cx: &App) -> PopupMenu {
    let Some(bench) = this.upgrade() else {
        return popup;
    };
    let bench = bench.read(cx);
    let tree = &bench.files;
    let row = (tree.menu_row.clone())
        .or_else(|| Some((tree.main_root().filter(|_| tree.flat())?.to_owned(), true)));
    let whole = tree.menu_row.is_none();
    let popup = match &row {
        Some((path, dir)) => of_row(popup, bench, this, path, *dir, cx),
        None => popup.item(
            MenuRow::new(t!("Collapse folders"))
                .icon(Icon::CollapseAll)
                .item(cx)
                .on_click(on(this, Path::new(""), true, |bench, _, _, _, cx| {
                    bench.files.collapse_all();
                    bench.parts.redraw(&bench.parts.agents, cx);
                })),
        ),
    };
    let Some(project) = (bench.project()).filter(|project| whole && attaches(bench, project))
    else {
        return popup;
    };
    let (this, project) = (this.clone(), project.id.clone());
    popup.separator().item(
        MenuRow::new(t!("Attach folder…"))
            .icon(Icon::FolderPlus)
            .item(cx)
            .on_click(move |_, _, cx| {
                let _ = this.update(cx, |bench, cx| bench.choose_folders(&project, cx));
            }),
    )
}

/// What a click on a menu item does to the row it is about.
fn on(
    bench: &WeakEntity<Workbench>,
    path: &Path,
    dir: bool,
    work: fn(&mut Workbench, &Path, bool, &mut Window, &mut Context<Workbench>),
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let (bench, path) = (bench.clone(), path.to_owned());
    move |_, window, cx| {
        let _ = bench.update(cx, |bench, cx| work(bench, &path, dir, window, cx));
    }
}

fn of_row(
    popup: PopupMenu,
    bench: &Workbench,
    this: &WeakEntity<Workbench>,
    path: &Path,
    dir: bool,
    cx: &App,
) -> PopupMenu {
    let whole = bench.files.root_at(path);
    let mut popup = if dir {
        popup
            .item(
                PopupMenuItem::new(t!("New File"))
                    .icon(Icon::FilePlus)
                    .on_click(on(this, path, dir, |bench, path, _, window, cx| {
                        bench.files.selected_dir = Some(path.to_owned());
                        bench.name_new_entry(false, window, cx);
                    })),
            )
            .item(
                PopupMenuItem::new(t!("New Folder"))
                    .icon(Icon::FolderPlus)
                    .on_click(on(this, path, dir, |bench, path, _, window, cx| {
                        bench.files.selected_dir = Some(path.to_owned());
                        bench.name_new_entry(true, window, cx);
                    })),
            )
            .when(bench.runs_processes(), |popup| {
                popup.separator().item(
                    PopupMenuItem::new(t!("Open terminal here"))
                        .icon(Icon::Terminal)
                        .on_click(on(this, path, dir, |bench, path, _, _, cx| {
                            bench.new_terminal_at(path, cx)
                        })),
                )
            })
    } else {
        popup.item(PopupMenuItem::new(t!("Open")).icon(Icon::File).on_click(on(
            this,
            path,
            dir,
            |bench, path, _, _, cx| bench.open_file(path, cx),
        )))
    };
    if whole.is_none() {
        popup = popup
            .separator()
            .item(
                PopupMenuItem::new(t!("Rename…"))
                    .icon(Icon::Pencil)
                    .on_click(on(this, path, dir, |bench, path, dir, window, cx| {
                        bench.rename_entry(path, dir, window, cx)
                    })),
            )
            .item(
                MenuRow::new(t!("Delete"))
                    .icon(Icon::Trash)
                    .danger(true)
                    .item(cx)
                    .on_click(on(this, path, dir, |bench, path, _, _, cx| {
                        bench.delete_entry(path.to_owned(), cx)
                    })),
            );
    }
    popup = popup.separator();
    if matches!(bench.files.place, Place::This) {
        let revealed = path.to_owned();
        popup = popup.item(
            PopupMenuItem::new(crate::i18n::tr(ui::REVEAL))
                .icon(Icon::Folder)
                .on_click(move |_, _, cx| cx.reveal_path(&revealed)),
        );
    }
    let relative = (bench.files.root_of(path))
        .filter(|_| whole.is_none())
        .and_then(|root| path.strip_prefix(&root.path).ok())
        .map(|relative| relative.to_string_lossy().into_owned());
    let mut copies = vec![(
        t!("Copy Path"),
        path.to_string_lossy().into_owned(),
        t!("Copied path"),
    )];
    copies.extend(relative.map(|relative| {
        (
            t!("Copy Relative Path"),
            relative,
            t!("Copied relative path"),
        )
    }));
    for (label, copied, said) in copies {
        popup = popup.item(PopupMenuItem::new(label).icon(Icon::Copy).on_click(
            move |_, window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                window.push_notification(toast::success(said), cx);
            },
        ));
    }
    let open = (bench.project()).is_some_and(|project| Access::of(project) == Access::Open);
    let Some(folder) = whole.filter(|root| open && root.kind == LocalRootKind::Folder) else {
        return popup;
    };
    let (this, id) = (this.clone(), folder.id.clone());
    popup.separator().item(
        MenuRow::new(t!("Detach folder"))
            .icon(Icon::Close)
            .item(cx)
            .on_click(move |_, _, cx| {
                let _ = this.update(cx, |bench, cx| bench.detach_folder(&id, cx));
            }),
    )
}

impl Workbench {
    /// Shows the folders of the project in front, as its core has them now.
    pub(crate) fn show_files(&mut self) {
        let project = self.project();
        let roots = project.map(ProjectInfo::local_roots).unwrap_or_default();
        let project = project.map(|project| project.path.clone());
        let core = self.target();
        self.files.show(project, roots, &core);
    }

    /// Lists again the folders that changed while the tree was out of sight, and reads what git
    /// says of the open repositories no watch follows.
    pub(super) fn catch_up_files(&mut self, cx: &mut Context<Self>) {
        let core = self.target();
        self.files.catch_up(&core);
        let watched = self.git_repo().map(PathBuf::from);
        for repo in std::mem::take(&mut self.files.marks_behind) {
            if watched.as_ref() == Some(&repo) || !self.files.expanded.contains(&repo) {
                continue;
            }
            let asked = core.request_typed::<git_call::Status>(git_call::Status {
                repo: repo.to_string_lossy().into_owned(),
            });
            cx.spawn(async move |bench, cx| {
                let Ok(status) = asked.await else {
                    return;
                };
                let _ = bench.update(cx, |bench, cx| {
                    if bench.files.root_at(&repo).is_some() {
                        bench.files.mark(&repo, &status);
                        bench.parts.redraw(&bench.parts.agents, cx);
                    }
                });
            })
            .detach();
        }
    }
}
