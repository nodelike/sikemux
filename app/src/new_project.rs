//! Making a project from its name alone, or with a folder, a new repository or any number already
//! on this host. A project is work of any kind, so code waits behind one line. The first run asks
//! the same on a page of its own.

use std::path::PathBuf;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, AnyElement, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, PathPromptOptions, Role, SharedString, StatefulInteractiveElement, Styled,
    Subscription, Transformation, Window,
};
use std::rc::Rc;

use sikemux_calls::call;
use sikemux_calls::new_project::{AttachRepoSpec, NewProjectParams};

use crate::hosts::Place;
use crate::icons::Icon;
use crate::pickers::picker::ThenPicked;
use crate::theme::{
    self, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, TEXT_2XS, TEXT_LG, TEXT_SM,
    TEXT_XS,
};
use crate::ui::{self, dialog, Button, Clicks, IconButton, Segmented, Variant};
use crate::workbench::Workbench;

/// About how many letters of a path a row shows before it drops folders from the middle.
const SHOWN_PATH: usize = 38;
/// How tall the list of repositories grows before it scrolls.
const LIST_HEIGHT: f32 = 168.;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Start {
    NoRepo,
    NewRepo,
    Existing,
}

impl Start {
    const ALL: [Start; 3] = [Start::NoRepo, Start::NewRepo, Start::Existing];

    pub(crate) fn next(self) -> Self {
        match self {
            Start::NoRepo => Start::NewRepo,
            Start::NewRepo => Start::Existing,
            Start::Existing => Start::NoRepo,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Start::NoRepo => t!("No code"),
            Start::NewRepo => t!("New repository"),
            Start::Existing => t!("Existing"),
        }
    }
}

/// The project being made, while its dialog or the first run's page is open.
pub struct Making {
    place: Place,
    space: Option<String>,
    pub(crate) name: Entity<InputState>,
    /// The project's own folder, when it is not to be a new one in the projects folder.
    folder: Option<PathBuf>,
    pub(crate) start: Start,
    /// The repositories to attach, the main one first.
    repos: Vec<PathBuf>,
    /// Whether the folder and code choices are shown.
    pub(crate) open: bool,
    then: ThenPicked,
    pub(crate) working: bool,
    refused: Option<SharedString>,
    _typed: Subscription,
}

impl Making {
    pub(crate) fn new(
        name: &str,
        place: Place,
        space: Option<String>,
        then: ThenPicked,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> Self {
        let name = cx.new(|cx| {
            let mut state =
                InputState::new(window, cx).placeholder(t!("Quarterly close, Website, Hiring…"));
            state.set_value(name.to_owned(), window, cx);
            state
        });
        let typed = cx.subscribe(&name, |bench, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                bench.change_making(cx, |_| {});
            }
        });
        Self {
            place,
            space,
            name,
            folder: None,
            start: Start::NoRepo,
            repos: Vec::new(),
            open: false,
            then,
            working: false,
            refused: None,
            _typed: typed,
        }
    }

    pub(crate) fn typed(&self, cx: &gpui_kit::App) -> String {
        self.name.read(cx).value().trim().to_owned()
    }

    /// Whether the code it is to have has been picked.
    pub(crate) fn has_its_code(&self) -> bool {
        self.start != Start::Existing || !self.repos.is_empty()
    }

    fn ready(&self, name: &str) -> bool {
        !name.is_empty() && self.has_its_code()
    }

    /// Shows or hides the folder and code choices. Hidden, they never hold the project up.
    pub(crate) fn toggle_choices(&mut self) {
        self.open = !self.open;
        if !self.open && !self.has_its_code() {
            self.start = Start::NoRepo;
        }
    }

    /// What is attached, for the line that hides the choices.
    pub(crate) fn attached(&self) -> Option<String> {
        let folder = self.folder.as_deref().map(ui::path::file_name);
        match (self.start, self.repos.as_slice()) {
            (Start::Existing, [only]) => Some(ui::path::file_name(only)),
            (Start::Existing, [_, ..]) => {
                Some(t!("{count} repositories", count = self.repos.len()))
            }
            (Start::NewRepo, _) => Some(t!("New repository").to_owned()),
            _ => folder,
        }
    }

    /// Where the project lives: the folder picked, or the only repository's own.
    fn own_folder(&self) -> Option<PathBuf> {
        self.folder.clone().or_else(|| match self.repos.as_slice() {
            [only] if self.start == Start::Existing => Some(only.clone()),
            _ => None,
        })
    }

    pub(crate) fn params(&self, name: String) -> NewProjectParams {
        let repos = match self.start {
            Start::Existing => (self.repos.iter().enumerate())
                .map(|(index, path)| AttachRepoSpec {
                    path: path.clone(),
                    name: None,
                    primary: index == 0,
                })
                .collect(),
            _ => Vec::new(),
        };
        NewProjectParams {
            name,
            space: self.space.clone(),
            folder: self.own_folder(),
            init_git: self.start == Start::NewRepo,
            repos,
        }
    }
}

fn shown(path: &std::path::Path) -> String {
    let home = ui::path::this_home();
    let path = ui::path::tilde(&path.to_string_lossy(), home.as_deref());
    ui::path::middle(&path, SHOWN_PATH)
}

impl Workbench {
    /// Asks what a new project on the host in front is called and which repositories it has.
    pub(crate) fn new_project(
        &mut self,
        name: &str,
        then: ThenPicked,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let place = self.place();
        let space = (place == Place::This).then(|| self.shown_space()).flatten();
        let making = Making::new(name, place, space, then, window, cx);
        making.name.update(cx, |name, cx| name.focus(window, cx));
        self.overlays.making_project = Some(making);
        cx.notify();
    }

    /// The project being made: the dialog's, or the first run's, which no dialog opens over.
    fn making(&mut self) -> Option<&mut Making> {
        match self.overlays.making_project.is_some() {
            true => self.overlays.making_project.as_mut(),
            false => crate::screens::welcome::making(self),
        }
    }

    pub(crate) fn change_making(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Making),
    ) {
        if let Some(making) = self.making().filter(|making| !making.working) {
            making.refused = None;
            change(making);
            self.parts.redraw(&self.parts.over, cx);
            cx.notify();
        }
    }

    fn close_making(&mut self, cx: &mut Context<Self>) {
        self.overlays.making_project = None;
        cx.notify();
    }

    pub(crate) fn choose_making_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_making_folders(false, window, cx, |making, paths| {
            making.folder = paths.into_iter().next();
        });
    }

    pub(crate) fn add_making_repos(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_making_folders(true, window, cx, |making, paths| {
            for path in paths {
                if !making.repos.contains(&path) {
                    making.repos.push(path);
                }
            }
        });
    }

    fn pick_making_folders(
        &mut self,
        multiple: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
        take: impl FnOnce(&mut Making, Vec<PathBuf>) + 'static,
    ) {
        let Some(name) = self.making().map(|making| making.name.clone()) else {
            return;
        };
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple,
            prompt: Some(t!("Choose").into()),
        });
        cx.spawn_in(window, async move |bench, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let _ = bench.update_in(cx, |bench, window, cx| {
                // The dialog may have been closed and opened again behind the system's.
                if bench.making().is_none_or(|open| open.name != name) {
                    return;
                }
                let called = paths.first().map(|path| ui::path::file_name(path));
                bench.change_making(cx, |making| take(making, paths));
                if let Some(called) = called.filter(|_| name.read(cx).value().trim().is_empty()) {
                    name.update(cx, |state, cx| state.set_value(called, window, cx));
                }
                name.update(cx, |state, cx| state.focus(window, cx));
            });
        })
        .detach();
    }

    fn make_typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(making) = self.overlays.making_project.as_mut() else {
            return;
        };
        let name = making.typed(cx);
        if making.working || !making.ready(&name) {
            return;
        }
        making.working = true;
        making.refused = None;
        let (place, then, dialog) = (making.place.clone(), making.then, making.name.clone());
        let params = making.params(name);
        let asked = crate::core::Target::new(&self.asks, place.clone())
            .request_typed::<call::NewProject>(params);
        cx.notify();
        cx.spawn_in(window, async move |bench, cx| {
            let made = asked.await;
            let _ = bench.update_in(cx, |bench, window, cx| {
                let open =
                    (bench.overlays.making_project.as_mut()).filter(|making| making.name == dialog);
                match (&made, open) {
                    (Err(error), Some(making)) => {
                        making.working = false;
                        making.refused = Some(ui::sentence_case(error).into());
                        cx.notify();
                        return;
                    }
                    (Ok(_), Some(_)) => bench.close_making(cx),
                    _ => {}
                }
                if bench.place() == place {
                    bench.show_made(made, then, window, cx);
                }
            });
        })
        .detach();
    }
}

/// A block of choices under its name. `scale` is 1 in the dialog and more on the first run's page.
fn block(name: &'static str, content: impl IntoElement, scale: f32, t: &Tokens) -> gpui_kit::Div {
    div()
        .flex()
        .flex_col()
        .gap(SPACE_1H)
        .child(ui::text(name, TEXT_XS * scale, FontWeight::MEDIUM).text_color(t.text_secondary))
        .child(content)
}

fn note(words: impl Into<SharedString>, scale: f32, t: &Tokens) -> gpui_kit::Div {
    div()
        .text_size(theme::ui_text(TEXT_XS * scale))
        .line_height(theme::ui_text(TEXT_LG * scale))
        .text_color(t.text_tertiary)
        .child(words.into())
}

fn folder_row(making: &Making, scale: f32, t: &Tokens, cx: &mut Context<Workbench>) -> AnyElement {
    let here = making.place == Place::This;
    let own = making.own_folder();
    let chosen = making.folder.is_some();
    div()
        .h(px((32. * scale).round()))
        .pl(SPACE_2H)
        .pr(SPACE_1)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .border(theme::border())
        .border_color(t.border)
        .rounded(theme::radius_2())
        .child(ui::icon(Icon::Folder, 12. * scale).text_color(t.text_tertiary))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(TEXT_XS * scale))
                .map(|label| match own {
                    Some(path) => label
                        .font_family(theme::mono_font())
                        .text_size(theme::ui_text(TEXT_2XS * scale))
                        .text_color(t.text_secondary)
                        .child(shown(&path)),
                    None => label
                        .text_color(t.text_tertiary)
                        .child(t!("A new one in your projects folder")),
                }),
        )
        .when(chosen, |row| {
            row.child(
                IconButton::new(
                    "new-project-folder-clear",
                    Icon::Close,
                    t!("Use a new folder"),
                )
                .small()
                .on_click(cx.listener(|bench, _, _, cx| {
                    bench.change_making(cx, |making| making.folder = None)
                })),
            )
        })
        .when(here, |row| {
            row.child(
                Button::new("new-project-folder", t!("Choose…"), Variant::Ghost)
                    .sized((24. * scale).round(), 9. * scale, TEXT_XS * scale)
                    .on_click(
                        cx.listener(|bench, _, window, cx| bench.choose_making_folder(window, cx)),
                    ),
            )
        })
        .into_any_element()
}

fn repo_rows(making: &Making, scale: f32, t: &Tokens, cx: &mut Context<Workbench>) -> AnyElement {
    let several = making.repos.len() > 1;
    let hover = t.surface_hover;
    let rows = making.repos.iter().enumerate().map(|(index, path)| {
        div()
            .id(("new-project-repo", index))
            .h(px((30. * scale).round()))
            .flex_none()
            .pl(SPACE_2H)
            .pr(SPACE_1)
            .flex()
            .items_center()
            .gap(SPACE_2)
            .rounded(theme::radius_2())
            .hover(move |row| row.bg(hover))
            .child(ui::icon(Icon::Git, 12. * scale).text_color(t.text_tertiary))
            .child(
                ui::text(
                    ui::path::file_name(path),
                    TEXT_XS * scale,
                    FontWeight::MEDIUM,
                )
                .flex_none()
                .text_color(t.text_primary),
            )
            .child(
                ui::mono(shown(path), TEXT_2XS * scale, cx)
                    .flex_1()
                    .min_w_0()
                    .truncate(),
            )
            .when(several && index == 0, |row| {
                row.child(ui::meta(t!("main"), cx).flex_none())
            })
            .when(index > 0, |row| {
                row.child(
                    IconButton::new(("new-project-main", index), Icon::Star, t!("Make main"))
                        .small()
                        .on_click(cx.listener(move |bench, _, _, cx| {
                            bench.change_making(cx, |making| {
                                let path = making.repos.remove(index);
                                making.repos.insert(0, path);
                            })
                        })),
                )
            })
            .child(
                IconButton::new(("new-project-drop", index), Icon::Close, t!("Leave out"))
                    .small()
                    .on_click(cx.listener(move |bench, _, _, cx| {
                        bench.change_making(cx, |making| {
                            making.repos.remove(index);
                        })
                    })),
            )
    });
    div()
        .flex()
        .flex_col()
        .gap(SPACE_1)
        .when(!making.repos.is_empty(), |list| {
            list.child(
                div()
                    .id("new-project-repos")
                    .max_h(px(LIST_HEIGHT))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .p(SPACE_1)
                    .border(theme::border())
                    .border_color(t.border)
                    .rounded(theme::radius_2())
                    .children(rows),
            )
        })
        .child(
            div().flex().child(
                Button::new(
                    "new-project-add-repos",
                    t!("Add repositories…"),
                    Variant::Outline,
                )
                .icon(Icon::Plus)
                .sized((24. * scale).round(), 9. * scale, TEXT_XS * scale)
                .on_click(cx.listener(|bench, _, window, cx| bench.add_making_repos(window, cx))),
            ),
        )
        .into_any_element()
}

/// The code and the folder a project starts with.
pub(crate) fn choices(making: &Making, scale: f32, cx: &mut Context<Workbench>) -> gpui_kit::Div {
    let t = Tokens::get(cx).clone();
    let this = cx.entity();
    // Only this host's folders can be picked with its own dialog.
    let starts: Vec<Start> = (Start::ALL.into_iter())
        .filter(|start| *start != Start::Existing || making.place == Place::This)
        .collect();
    let selected = starts.iter().position(|start| *start == making.start);
    let picker = Segmented::words(
        "new-project-start",
        starts.iter().map(|s| (s.label().into(), None)).collect(),
        selected.unwrap_or_default(),
    )
    .on_select(move |&index, _, cx| {
        let Some(&start) = starts.get(index) else {
            return;
        };
        this.update(cx, |bench, cx| {
            bench.change_making(cx, |making| making.start = start)
        });
    });
    let said = match making.start {
        Start::NoRepo => t!("Chats, tasks and files. You can add code any time."),
        Start::NewRepo => t!("Starts a git repository in the project's folder."),
        Start::Existing => {
            t!("Repositories stay where they are on disk. Chats start in the project's folder.")
        }
    };
    let code = div()
        .flex()
        .flex_col()
        .gap(SPACE_2)
        .child(div().flex().child(picker))
        .child(note(said, scale, &t))
        .when(making.start == Start::Existing, |block| {
            block.child(repo_rows(making, scale, &t, cx))
        });
    div()
        .flex()
        .flex_col()
        .gap(SPACE_3)
        .child(block(t!("Code"), code, scale, &t))
        .child(block(
            t!("Folder"),
            folder_row(making, scale, &t, cx),
            scale,
            &t,
        ))
}

/// The line the dialog's choices wait behind.
fn attach_line(making: &Making, t: &Tokens, cx: &mut Context<Workbench>) -> AnyElement {
    let ink = t.text_primary;
    div()
        .flex()
        .child(
            div()
                .id("new-project-attach")
                .role(Role::Button)
                .aria_label(SharedString::from(t!("Attach a folder or code")))
                .test_support()
                .aria_expanded(making.open)
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .cursor_pointer()
                .text_size(theme::ui_text(TEXT_SM))
                .text_color(t.text_secondary)
                .hover(move |line| line.text_color(ink))
                .clicks(
                    cx.listener(|bench, _, _, cx| bench.change_making(cx, Making::toggle_choices)),
                )
                .child(ui::icon(Icon::FolderPlus, 13.))
                .child(t!("Attach a folder or code"))
                .children(
                    (making.attached().filter(|_| !making.open))
                        .map(|what| div().text_color(t.text_tertiary).child(what)),
                )
                .child(chevron(making.open, 12.)),
        )
        .into_any_element()
}

/// A chevron pointing down, turned round while what is under it shows.
pub(crate) fn chevron(open: bool, size: f32) -> gpui_kit::Svg {
    let turned = if open { std::f32::consts::PI } else { 0. };
    ui::icon(Icon::ChevronDown, size)
        .with_transformation(Transformation::rotate(gpui_kit::radians(turned)))
}

/// The dialog, while one is open.
pub fn view(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let making = bench.overlays.making_project.as_ref()?;
    let t = Tokens::get(cx).clone();
    let name = making.typed(cx);
    let this = cx.entity();
    let refused = (making.refused.clone()).map(|why| note(why, 1., &t).text_color(t.danger));
    let body = dialog::marked_body()
        .pt(SPACE_3)
        .gap(SPACE_3)
        .child(dialog::field(t!("Name"), &making.name, false, cx))
        .child(attach_line(making, &t, cx))
        .when(making.open, |body| body.child(choices(making, 1., cx)))
        .children(refused)
        .into_any_element();
    let close: dialog::Answer = {
        let this = this.clone();
        Rc::new(move |_, cx| this.update(cx, |bench, cx| bench.close_making(cx)))
    };
    let make: dialog::Answer =
        Rc::new(move |window, cx| this.update(cx, |bench, cx| bench.make_typed(window, cx)));
    let label = if making.working {
        t!("Creating…")
    } else {
        t!("Create")
    };
    let foot = dialog::hinted_foot(dialog::escape(t!("cancel"), cx), cx)
        .child(dialog::button(
            "new-project-cancel",
            t!("Cancel").into(),
            None,
            close.clone(),
            cx,
        ))
        .child(
            dialog::button(
                "new-project-create",
                label.into(),
                Some(t.accent),
                make.clone(),
                cx,
            )
            .disabled(!making.ready(&name))
            .busy(making.working),
        );
    let title = t!("New project").into();
    Some(
        dialog::marked_sheet(Icon::FolderPlus, title, body, foot, make, close, cx)
            .into_any_element(),
    )
}
