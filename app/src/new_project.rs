//! Making a project from its name: with no repository, a new one, or any number already on this
//! host. A project is work of any kind, so none of the three is the odd one out.

use std::path::PathBuf;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, PathPromptOptions, SharedString, StatefulInteractiveElement, Styled,
    Subscription, Window,
};
use std::rc::Rc;

use sikemux_calls::call;
use sikemux_calls::new_project::{AttachRepoSpec, NewProjectParams};

use crate::hosts::Place;
use crate::icons::Icon;
use crate::pickers::picker::ThenPicked;
use crate::theme::{
    self, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, TEXT_2XS, TEXT_LG, TEXT_XS,
};
use crate::ui::{self, dialog, Button, IconButton, Segmented, Variant};
use crate::workbench::Workbench;

/// About how many letters of a path a row shows before it drops folders from the middle.
const SHOWN_PATH: usize = 38;
/// How tall the list of repositories grows before it scrolls.
const LIST_HEIGHT: f32 = 168.;

#[derive(Clone, Copy, PartialEq)]
enum Start {
    NoRepo,
    NewRepo,
    Existing,
}

impl Start {
    const ALL: [Start; 3] = [Start::NoRepo, Start::NewRepo, Start::Existing];

    fn label(self) -> &'static str {
        match self {
            Start::NoRepo => t!("None"),
            Start::NewRepo => t!("New"),
            Start::Existing => t!("Existing"),
        }
    }
}

/// The project being made, while its dialog is open.
pub struct Making {
    place: Place,
    space: Option<String>,
    name: Entity<InputState>,
    /// The project's own folder, when it is not to be a new one in the projects folder.
    folder: Option<PathBuf>,
    start: Start,
    /// The repositories to attach, the main one first.
    repos: Vec<PathBuf>,
    then: ThenPicked,
    working: bool,
    refused: Option<SharedString>,
    _typed: Subscription,
}

impl Making {
    fn typed(&self, cx: &gpui_kit::App) -> String {
        self.name.read(cx).value().trim().to_owned()
    }

    fn ready(&self, name: &str) -> bool {
        !name.is_empty() && (self.start != Start::Existing || !self.repos.is_empty())
    }

    /// Where the project lives: the folder picked, or the only repository's own.
    fn own_folder(&self) -> Option<PathBuf> {
        self.folder.clone().or_else(|| match self.repos.as_slice() {
            [only] if self.start == Start::Existing => Some(only.clone()),
            _ => None,
        })
    }

    fn params(&self, name: String) -> NewProjectParams {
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
        let name = cx.new(|cx| {
            let mut state =
                InputState::new(window, cx).placeholder(t!("Quarterly close, Website, Hiring…"));
            state.set_value(name.to_owned(), window, cx);
            state.focus(window, cx);
            state
        });
        let typed = cx.subscribe(&name, |bench, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                bench.change_making(cx, |_| {});
            }
        });
        self.overlays.making_project = Some(Making {
            place,
            space,
            name,
            folder: None,
            start: Start::NewRepo,
            repos: Vec::new(),
            then,
            working: false,
            refused: None,
            _typed: typed,
        });
        cx.notify();
    }

    fn change_making(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Making)) {
        if let Some(making) = self.overlays.making_project.as_mut().filter(|m| !m.working) {
            making.refused = None;
            change(making);
            cx.notify();
        }
    }

    fn close_making(&mut self, cx: &mut Context<Self>) {
        self.overlays.making_project = None;
        cx.notify();
    }

    fn choose_making_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_making_folders(false, window, cx, |making, paths| {
            making.folder = paths.into_iter().next();
        });
    }

    fn add_making_repos(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
        let Some(dialog) = self.overlays.making_project.as_ref() else {
            return;
        };
        let name = dialog.name.clone();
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
                if (bench.overlays.making_project.as_ref()).is_none_or(|open| open.name != name) {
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

/// A block of the dialog under its name.
fn block(name: &'static str, content: impl IntoElement, t: &Tokens) -> gpui_kit::Div {
    div()
        .flex()
        .flex_col()
        .gap(SPACE_1H)
        .child(ui::text(name, TEXT_XS, FontWeight::MEDIUM).text_color(t.text_secondary))
        .child(content)
}

fn note(words: impl Into<SharedString>, t: &Tokens) -> gpui_kit::Div {
    div()
        .text_size(theme::ui_text(TEXT_XS))
        .line_height(theme::ui_text(TEXT_LG))
        .text_color(t.text_tertiary)
        .child(words.into())
}

fn folder_row(making: &Making, t: &Tokens, cx: &mut Context<Workbench>) -> AnyElement {
    let here = making.place == Place::This;
    let own = making.own_folder();
    let chosen = making.folder.is_some();
    div()
        .h(px(32.))
        .pl(SPACE_2H)
        .pr(SPACE_1)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .border(theme::border())
        .border_color(t.border)
        .rounded(theme::radius_2())
        .child(ui::icon(Icon::Folder, 12.).text_color(t.text_tertiary))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(TEXT_XS))
                .map(|label| match own {
                    Some(path) => label
                        .font_family(theme::mono_font())
                        .text_size(theme::ui_text(TEXT_2XS))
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
                    .sized(24., 9., TEXT_XS)
                    .on_click(
                        cx.listener(|bench, _, window, cx| bench.choose_making_folder(window, cx)),
                    ),
            )
        })
        .into_any_element()
}

fn repo_rows(making: &Making, t: &Tokens, cx: &mut Context<Workbench>) -> AnyElement {
    let several = making.repos.len() > 1;
    let hover = t.surface_hover;
    let rows = making.repos.iter().enumerate().map(|(index, path)| {
        div()
            .id(("new-project-repo", index))
            .h(px(30.))
            .flex_none()
            .pl(SPACE_2H)
            .pr(SPACE_1)
            .flex()
            .items_center()
            .gap(SPACE_2)
            .rounded(theme::radius_2())
            .hover(move |row| row.bg(hover))
            .child(ui::icon(Icon::Git, 12.).text_color(t.text_tertiary))
            .child(
                ui::text(ui::path::file_name(path), TEXT_XS, FontWeight::MEDIUM)
                    .flex_none()
                    .text_color(t.text_primary),
            )
            .child(
                ui::mono(shown(path), TEXT_2XS, cx)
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
                .sized(24., 9., TEXT_XS)
                .on_click(cx.listener(|bench, _, window, cx| bench.add_making_repos(window, cx))),
            ),
        )
        .into_any_element()
}

/// The dialog, while one is open.
pub fn view(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let making = bench.overlays.making_project.as_ref()?;
    let t = Tokens::get(cx).clone();
    let name = making.typed(cx);
    let this = cx.entity();
    // Only this host's folders can be picked with this computer's own dialog.
    let starts: Vec<Start> = (Start::ALL.into_iter())
        .filter(|start| *start != Start::Existing || making.place == Place::This)
        .collect();
    let selected = starts.iter().position(|start| *start == making.start);
    let picker = {
        let (this, starts) = (this.clone(), starts.clone());
        Segmented::words(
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
        })
    };
    let said = match making.start {
        Start::NoRepo => t!("Chats, tasks and files, no git. Attach a repository any time."),
        Start::NewRepo => t!("Starts a git repository in the project's folder."),
        Start::Existing => {
            t!("Repositories stay where they are on disk. Chats start in the project's folder.")
        }
    };
    let repositories = div()
        .flex()
        .flex_col()
        .gap(SPACE_2)
        .child(div().flex().child(picker))
        .child(note(said, &t))
        .when(making.start == Start::Existing, |block| {
            block.child(repo_rows(making, &t, cx))
        });
    let refused = (making.refused.clone()).map(|why| note(why, &t).text_color(t.danger));
    let body = dialog::marked_body()
        .pt(SPACE_3)
        .gap(SPACE_3)
        .child(dialog::field(t!("Name"), &making.name, false, cx))
        .child(block(t!("Repositories"), repositories, &t))
        .child(block(t!("Folder"), folder_row(making, &t, cx), &t))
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
