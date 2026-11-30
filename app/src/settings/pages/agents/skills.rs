//! Skills every agent Sikemux starts can use, kept only in Sikemux, and the
//! person's own skills in each agent's global folder, which can move in.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::component::input::{InputState, Textarea, TextareaState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, AppContext, Context, Entity, InteractiveElement, IntoElement,
    ParentElement, PathPromptOptions, RenderOnce, SharedString, Styled, Subscription, Window,
};
use gpui_transcript::{Markdown, Pen};
use sikemux_agents::skills::Skill;
use sikemux_calls::call;
use sikemux_calls::params::NoParams;
use sikemux_calls::skill_library::Located;
use sikemux_calls::skill_library::Named;
use sikemux_calls::skill_library::NewSkill;
use sikemux_calls::skill_library::SkillsOverview;
use sikemux_calls::skill_library::Source;
use sikemux_calls::Call;

use crate::core;
use crate::settings::rows;
use crate::settings::Settings;
use crate::theme::{
    self, Tokens, SPACE_0, SPACE_2, SPACE_2H, SPACE_3, SPACE_4, TEXT_2XS_H, TEXT_SM, TEXT_XS,
};
use crate::ui;
use crate::ui::Clicks;
use crate::workbench::Workbench;

/// What a search finds on this page.
pub(in crate::settings) const ENTRIES: &[crate::settings::index::Entry] = &[
    crate::settings::index::section(
        crate::settings::index::Page::Skills,
        "Every agent",
        "skills skill SKILL.md library claude codex opencode pi omp hermes grok remove show in files",
    ),
    crate::settings::index::row(
        crate::settings::index::Page::Skills,
        "Every agent",
        "Add skill",
        "add a skill new skill install a skill create git folder install new write",
    ),
    crate::settings::index::row(
        crate::settings::index::Page::Skills,
        "Every agent",
        "Read a skill",
        "read open view instructions skill.md body contents",
    ),
    crate::settings::index::section(
        crate::settings::index::Page::Skills,
        "One agent only",
        "your own skills global own folder",
    ),
    crate::settings::index::row(
        crate::settings::index::Page::Skills,
        "One agent only",
        "Give to every agent",
        "move into sikemux adopt",
    ),
];

enum Instructions {
    Loading,
    Read(Rc<Markdown>),
    Unreadable,
}

#[derive(Clone, Copy, PartialEq)]
enum Form {
    Create,
    Install,
}

pub struct Fields {
    overview: Option<SkillsOverview>,
    form: Option<Form>,
    name: Entity<InputState>,
    description: Entity<InputState>,
    body: Entity<TextareaState>,
    source: Entity<InputState>,
    subfolder: Entity<InputState>,
    busy: bool,
    /// What failed, and on which row: the open form, or one skill's Remove or Move.
    failure: Option<(String, String)>,
    moving: Option<String>,
    /// The skill whose instructions are open under its row.
    reading: Option<(PathBuf, Instructions)>,
    _typing: Vec<Subscription>,
}

impl Fields {
    pub fn new(bench: &Workbench, window: &mut Window, cx: &mut Context<Workbench>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("deploy-preview"));
        let description = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("What it does and when an agent should use it"))
        });
        let body = cx.new(|cx| {
            TextareaState::new(window, cx).placeholder(t!("The instructions, in markdown"))
        });
        let source = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!("A folder with a SKILL.md, or a Git URL"))
        });
        let subfolder = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!(
                "Folder inside the repository, if the skill is not at its root"
            ))
        });
        let typing = vec![
            super::super::follow_typing(bench, &name, cx),
            super::super::follow_typing(bench, &description, cx),
            super::super::follow_typing(bench, &source, cx),
        ];
        Self {
            overview: None,
            form: None,
            name,
            description,
            body,
            source,
            subfolder,
            busy: false,
            failure: None,
            moving: None,
            reading: None,
            _typing: typing,
        }
    }
}

/// Changes the skills page's list and forms, and draws the pages again.
fn change_fields<R>(
    bench: &Workbench,
    cx: &mut App,
    change: impl FnOnce(&mut Fields, &mut Context<Settings>) -> R,
) -> Option<R> {
    super::change_fields(bench, cx, |fields, cx| change(&mut fields.skills, cx))
}

pub fn read(bench: &Workbench, cx: &mut Context<Workbench>) {
    let asks = bench.asks.clone();
    cx.spawn(async move |bench, cx| {
        let overview = core::Target::here(&asks)
            .request_typed::<call::SkillsOverview>(NoParams {})
            .await;
        let _ = bench.update(cx, |bench, cx| {
            if let Ok(overview) = overview {
                change_fields(bench, cx, |fields, _| fields.overview = Some(overview));
            }
        });
    })
    .detach();
}

/// Opens the instructions of the skill in `folder` under its row, or closes them.
fn toggle_reading(bench: &mut Workbench, folder: PathBuf, cx: &mut Context<Workbench>) {
    let opened = change_fields(bench, cx, |fields, _| {
        let open = fields
            .reading
            .as_ref()
            .is_some_and(|(reading, _)| *reading == folder);
        fields.reading = (!open).then(|| (folder.clone(), Instructions::Loading));
        !open
    });
    if opened != Some(true) {
        return;
    }
    cx.spawn(async move |bench, cx| {
        let text = cx
            .background_spawn({
                let folder = folder.clone();
                async move { sikemux_agents::skills::instructions_in(&folder) }
            })
            .await;
        let _ = bench.update(cx, |bench, cx| {
            change_fields(bench, cx, |fields, _| {
                if let Some((reading, shown)) = &mut fields.reading {
                    if *reading == folder {
                        *shown = match &text {
                            Some(text) => Instructions::Read(Rc::new(crate::reading::render(text))),
                            None => Instructions::Unreadable,
                        };
                    }
                }
            })
        });
    })
    .detach();
}

/// A skill's instructions, drawn as its markdown reads.
#[derive(gpui_kit::IntoElement)]
struct Read(SharedString, Rc<Markdown>);

impl RenderOnce for Read {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let pen = Pen::new(Rc::new(crate::reading::reading_style(TEXT_SM, cx)));
        pen.markdown(self.0, &self.1, window, cx)
    }
}

/// A skill's row, which opens its instructions under it when clicked.
fn readable(
    id: String,
    folder: &Path,
    row: gpui_kit::Div,
    fields: &Fields,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let shown = fields
        .reading
        .as_ref()
        .filter(|(reading, _)| reading == folder)
        .map(|(_, shown)| shown);
    let toggling = this.clone();
    let folder = folder.to_path_buf();
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .id(SharedString::from(format!("skill-row-{id}")))
                .hover(|row| row.bg(t.surface_hover.opacity(0.35)))
                .clicks(move |_, _, cx| {
                    let folder = folder.clone();
                    toggling.update(cx, |bench, cx| toggle_reading(bench, folder, cx))
                })
                .child(row),
        )
        .children(shown.map(|shown| {
            let body = match shown {
                Instructions::Loading => about(t!("Reading its SKILL.md…"), false, cx),
                Instructions::Unreadable => about(t!("Its SKILL.md could not be read."), true, cx),
                Instructions::Read(doc) => {
                    Read(format!("skill-text-{id}").into(), doc.clone()).into_any_element()
                }
            };
            div()
                .px(SPACE_4)
                .py(SPACE_3)
                .border_b(crate::theme::border())
                .border_color(t.line_soft)
                .child(body)
        }))
        .into_any_element()
}

/// Opens a form, or closes it, with its fields empty.
fn show(
    bench: &mut Workbench,
    form: Option<Form>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    change_fields(bench, cx, |fields, cx| {
        fields.form = form;
        fields.failure = None;
        for input in [
            &fields.name,
            &fields.description,
            &fields.source,
            &fields.subfolder,
        ] {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        fields
            .body
            .update(cx, |input, cx| input.set_value("", window, cx));
        let first = match form {
            Some(Form::Create) => Some(fields.name.clone()),
            Some(Form::Install) => Some(fields.source.clone()),
            None => None,
        };
        if let Some(first) = first {
            first.update(cx, |input, cx| input.focus(window, cx));
        }
    });
}

/// Runs the call `C`; a failure stays on the row `at`, and `after` runs once it worked.
fn run<C: Call + 'static>(
    bench: &mut Workbench,
    at: String,
    params: C::Params,
    after: impl FnOnce(&mut Fields) + 'static,
    cx: &mut Context<Workbench>,
) where
    C::Params: serde::Serialize,
    C::Answer: serde::de::DeserializeOwned + 'static,
{
    change_fields(bench, cx, |fields, _| {
        fields.busy = true;
        fields.failure = None;
    });
    let asked = core::Target::here(&bench.asks).request_typed::<C>(params);
    cx.spawn(async move |bench, cx| {
        let answer = asked.await;
        let _ = bench.update(cx, |bench, cx| {
            change_fields(bench, cx, |fields, _| {
                fields.busy = false;
                match answer {
                    Ok(_) => after(fields),
                    Err(message) => fields.failure = Some((at, message)),
                }
            });
            read(bench, cx);
        });
    })
    .detach();
}

fn submit(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let Some(fields) = super::fields(bench, cx).map(|agents| &agents.skills) else {
        return;
    };
    let text = |input: &Entity<InputState>| input.read(cx).value().trim().to_owned();
    let closes = |fields: &mut Fields| fields.form = None;
    match fields.form {
        Some(Form::Create) => {
            let skill = NewSkill {
                name: text(&fields.name),
                description: fields.description.read(cx).value().to_string(),
                body: fields.body.read(cx).value().to_string(),
            };
            run::<call::CreateSkill>(bench, "form".into(), skill, closes, cx);
        }
        Some(Form::Install) => {
            let subfolder = text(&fields.subfolder);
            let from = Source {
                source: text(&fields.source),
                subfolder: Some(subfolder).filter(|folder| !folder.is_empty()),
            };
            run::<call::InstallSkill>(bench, "form".into(), from, closes, cx);
        }
        None => {}
    }
}

fn choose_folder(_: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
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
        let Some(path) = paths
            .first()
            .map(|path| path.to_string_lossy().into_owned())
        else {
            return;
        };
        let _ = bench.update_in(cx, |bench, window, cx| {
            change_fields(bench, cx, |fields, cx| {
                fields
                    .source
                    .update(cx, |input, cx| input.set_value(path, window, cx))
            });
        });
    })
    .detach();
}

type Run = Rc<dyn Fn(&mut Workbench, &mut Window, &mut Context<Workbench>)>;

fn button(
    id: String,
    label: &'static str,
    variant: ui::Variant,
    disabled: bool,
    this: &Entity<Workbench>,
    run: Run,
) -> ui::Button {
    let this = this.clone();
    ui::Button::new(SharedString::from(id), label, variant)
        .disabled(disabled)
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            let run = run.clone();
            this.update(cx, |bench, cx| run(bench, window, cx))
        })
}

fn about(text: impl Into<SharedString>, failed: bool, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .text_size(crate::theme::ui_text(TEXT_2XS_H))
        .text_color(if failed { t.danger } else { t.text_tertiary })
        .child(text.into())
        .into_any_element()
}

/// A skill's row: its name, a line about it, and its buttons.
fn row(label: String, line: AnyElement, controls: impl IntoElement, t: &Tokens) -> gpui_kit::Div {
    div()
        .flex()
        .items_center()
        .gap(SPACE_3)
        .px(SPACE_4)
        .py(SPACE_2H)
        .border_b(crate::theme::border())
        .border_color(t.line_soft)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(SPACE_0)
                .child(
                    div()
                        .text_size(crate::theme::ui_text(TEXT_SM))
                        .text_color(t.text_primary)
                        .child(label),
                )
                .child(line),
        )
        .child(div().flex().gap(SPACE_2).child(controls))
}

/// The two ways to add a skill, over the form: writing one, or installing one.
fn tabs(open: Form, this: &Entity<Workbench>) -> AnyElement {
    let tab = |form: Form, id: &str, label: &'static str| {
        let variant = match form == open {
            true => ui::Variant::Outline,
            false => ui::Variant::Ghost,
        };
        button(
            id.into(),
            label,
            variant,
            false,
            this,
            Rc::new(move |bench, window, cx| show(bench, Some(form), window, cx)),
        )
    };
    div()
        .flex()
        .gap(SPACE_2)
        .child(tab(Form::Create, "skill-tab-write", t!("Write one")))
        .child(tab(Form::Install, "skill-tab-install", t!("Install")))
        .into_any_element()
}

pub fn render(
    fields: &Fields,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let failed = |at: &str| {
        fields
            .failure
            .as_ref()
            .filter(|(on, _)| on == at)
            .map(|(_, message)| message.clone())
    };
    let overview = fields.overview.as_ref();
    let skills: &[Skill] = overview.map_or(&[], |overview| &overview.skills);
    let clashes: &[String] = overview.map_or(&[], |overview| &overview.clashes);
    let library = overview
        .map(|overview| overview.library.to_string_lossy().into_owned())
        .unwrap_or_default();
    let busy = fields.busy;
    let is_open = |folder: &Path| {
        fields
            .reading
            .as_ref()
            .is_some_and(|(reading, _)| reading == folder)
    };

    let listed = skills.iter().map(|skill| {
        let name = skill.name.clone();
        let description = &skill.description;
        let path = skill.path.clone();
        let open = is_open(&skill.path);
        let line = match failed(&format!("remove:{name}")) {
            Some(message) => about(message, true, cx),
            None if clashes.contains(&name) => about(
                format!(
                    "{description} {}",
                    t!("Same name twice: one agent has its own skill by this name.")
                ),
                false,
                cx,
            ),
            None => about(description.to_owned(), false, cx),
        };
        let removing = name.clone();
        let controls = div()
            .flex()
            .gap(SPACE_2)
            .child(button(
                format!("skill-reveal-{name}"),
                crate::i18n::tr(ui::SHOW_IN_FILES),
                ui::Variant::Outline,
                false,
                this,
                Rc::new(move |_, _, cx| cx.reveal_path(&path)),
            ))
            .child(button(
                format!("skill-remove-{name}"),
                t!("Remove"),
                ui::Variant::Outline,
                busy,
                this,
                Rc::new(move |bench, _, cx| {
                    let name = removing.clone();
                    run::<call::RemoveSkill>(
                        bench,
                        format!("remove:{name}"),
                        Named { name },
                        |_| {},
                        cx,
                    )
                }),
            ))
            .child(rows::chevron(format!("skill-chevron-{name}"), open, cx));
        readable(
            name.clone(),
            &skill.path,
            row(name, line, controls, &t),
            fields,
            this,
            cx,
        )
    });

    let form: AnyElement = match fields.form {
        Some(Form::Create) => {
            let ready = !fields.name.read(cx).value().trim().is_empty()
                && !fields.description.read(cx).value().trim().is_empty();
            div()
                .flex()
                .flex_col()
                .gap(SPACE_2)
                .p(SPACE_4)
                .child(tabs(Form::Create, this))
                .children(failed("form").map(|message| about(message, true, cx)))
                .child(ui::Field::new(&fields.name))
                .child(ui::Field::new(&fields.description))
                .child(
                    div()
                        .border(crate::theme::border())
                        .border_color(t.line)
                        .rounded(theme::radius_2())
                        .text_size(crate::theme::ui_text(TEXT_XS))
                        .child(Textarea::new(&fields.body).h(px(140.)).bordered(false)),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(SPACE_2)
                        .child(button(
                            "skill-cancel".into(),
                            t!("Cancel"),
                            ui::Variant::Outline,
                            busy,
                            this,
                            Rc::new(|bench, window, cx| show(bench, None, window, cx)),
                        ))
                        .child(button(
                            "skill-create".into(),
                            t!("Create"),
                            ui::Variant::Primary,
                            busy || !ready,
                            this,
                            Rc::new(|bench, _, cx| submit(bench, cx)),
                        )),
                )
                .into_any_element()
        }
        Some(Form::Install) => {
            let source = fields.source.read(cx).value().trim().to_owned();
            let repository = !source.is_empty() && !source.starts_with('/');
            div()
                .flex()
                .flex_col()
                .gap(SPACE_2)
                .p(SPACE_4)
                .child(tabs(Form::Install, this))
                .children(failed("form").map(|message| about(message, true, cx)))
                .child(
                    div()
                        .flex()
                        .gap(SPACE_2)
                        .child(div().flex_1().child(ui::Field::new(&fields.source).mono()))
                        .child(button(
                            "skill-choose".into(),
                            t!("Choose folder"),
                            ui::Variant::Outline,
                            false,
                            this,
                            Rc::new(choose_folder),
                        )),
                )
                .when(repository, |form| {
                    form.child(ui::Field::new(&fields.subfolder).mono())
                })
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(SPACE_2)
                        .child(button(
                            "skill-cancel".into(),
                            t!("Cancel"),
                            ui::Variant::Outline,
                            busy,
                            this,
                            Rc::new(|bench, window, cx| show(bench, None, window, cx)),
                        ))
                        .child(button(
                            "skill-install".into(),
                            if busy {
                                t!("Installing…")
                            } else {
                                t!("Install")
                            },
                            ui::Variant::Primary,
                            busy || source.is_empty(),
                            this,
                            Rc::new(|bench, _, cx| submit(bench, cx)),
                        )),
                )
                .into_any_element()
        }
        None if fields.overview.is_some() && skills.is_empty() => rows::note(
            t!("Write a skill, or install one from a folder or a Git link."),
            cx,
        ),
        None => div().into_any_element(),
    };
    let add = button(
        "skill-new".into(),
        t!("Add skill"),
        ui::Variant::Outline,
        false,
        this,
        Rc::new(|bench, window, cx| show(bench, Some(Form::Create), window, cx)),
    )
    .into_any_element();

    let skills_section = rows::section_with(
        n!("Every agent"),
        (!skills.is_empty()).then(|| skills.len().to_string().into()),
        Some(add),
        (!library.is_empty()).then(|| t!("Kept in {library}", library = library).into()),
        lit("Every agent"),
        div().child(form).children(listed),
        cx,
    );

    let own: Vec<(&str, String, &Skill)> = overview
        .into_iter()
        .flat_map(|overview| &overview.own)
        .flat_map(|own| {
            let folder = own.folder.to_string_lossy().into_owned();
            let agent = own.agent.as_str();
            own.skills
                .iter()
                .map(move |skill| (agent, folder.clone(), skill))
        })
        .collect();
    let own_section = (!own.is_empty()).then(|| {
        let rows_of_own = own.iter().map(|(agent, folder, skill)| {
            let name = skill.name.clone();
            let path = skill.path.to_string_lossy().into_owned();
            let moving = fields.moving.as_deref() == Some(path.as_str());
            let line = match failed(&format!("move:{path}")) {
                Some(message) => about(message, true, cx),
                None if moving => about(
                    t!(
                        "Moves it out of {folder}, so {agent} outside Sikemux no longer has it.",
                        folder = folder,
                        agent = agent
                    ),
                    false,
                    cx,
                ),
                None => about(
                    format!(
                        "{} · {}",
                        t!("{agent} only", agent = agent),
                        skill.description
                    ),
                    false,
                    cx,
                ),
            };
            let controls: AnyElement = match moving {
                true => {
                    let moved = path.clone();
                    div()
                        .flex()
                        .gap(SPACE_2)
                        .child(button(
                            format!("skill-move-cancel-{path}"),
                            t!("Cancel"),
                            ui::Variant::Outline,
                            false,
                            this,
                            Rc::new(|bench, _, cx| {
                                change_fields(bench, cx, |fields, _| fields.moving = None);
                            }),
                        ))
                        .child(button(
                            format!("skill-move-{path}"),
                            t!("Move"),
                            ui::Variant::Primary,
                            busy,
                            this,
                            Rc::new(move |bench, _, cx| {
                                let path = moved.clone();
                                run::<call::AdoptSkill>(
                                    bench,
                                    format!("move:{path}"),
                                    Located { path: path.into() },
                                    |fields| fields.moving = None,
                                    cx,
                                )
                            }),
                        ))
                        .into_any_element()
                }
                false => {
                    let asked = path.clone();
                    button(
                        format!("skill-move-ask-{path}"),
                        t!("Give to every agent"),
                        ui::Variant::Outline,
                        false,
                        this,
                        Rc::new(move |bench, _, cx| {
                            change_fields(bench, cx, |fields, _| {
                                fields.moving = Some(asked.clone())
                            });
                        }),
                    )
                    .into_any_element()
                }
            };
            let open = is_open(&skill.path);
            let controls = div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(controls)
                .child(rows::chevron(format!("own-skill-chevron-{path}"), open, cx));
            readable(
                format!("own-{path}"),
                &skill.path,
                row(name, line, controls, &t),
                fields,
                this,
                cx,
            )
        });
        rows::section(
            n!("One agent only"),
            Some(own.len().to_string().into()),
            None,
            lit("One agent only"),
            div().children(rows_of_own),
            cx,
        )
    });
    div()
        .flex()
        .flex_col()
        .gap(px(28.))
        .child(skills_section)
        .children(own_section)
        .into_any_element()
}
