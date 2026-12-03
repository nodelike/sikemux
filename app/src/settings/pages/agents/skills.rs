//! Skills every agent Sikemux starts can use, kept only in Sikemux, and the
//! person's own skills in each agent's global folder, which can move in.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::component::input::{InputState, Textarea, TextareaState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Anchor, AnyElement, App, AppContext, Context, Entity, FontWeight, InteractiveElement,
    IntoElement, ParentElement, PathPromptOptions, RenderOnce, SharedString, Styled, Subscription,
    Window,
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
use crate::icons::Icon;
use crate::settings::rows;
use crate::settings::Settings;
use crate::theme::{
    self, Tokens, SPACE_1, SPACE_2, SPACE_3, SPACE_4, TEXT_2XS_H, TEXT_SM, TEXT_XS,
};
use crate::ui::{self, Clicks, MenuRow};
use crate::workbench::Workbench;

/// What a search finds on this page.
pub(in crate::settings) const ENTRIES: &[crate::settings::index::Entry] = &[
    crate::settings::index::section(
        crate::settings::index::Page::Skills,
        "Every agent",
        "skills skill SKILL.md library claude codex opencode pi omp hermes grok remove show in files reveal in finder",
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
        "read open view instructions skill.md body contents details use it when from agents comes with",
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
    /// Its instructions, and the other files its folder comes with.
    Read(Rc<Markdown>, Vec<String>),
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
    /// The skill open in the reader, in place of the lists.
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

/// Opens the skill in `folder` in the reader, or closes the reader.
fn toggle_reading(bench: &mut Workbench, folder: PathBuf, cx: &mut Context<Workbench>) {
    let opened = change_fields(bench, cx, |fields, _| {
        fields.moving = None;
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
        let (text, files) = cx
            .background_spawn({
                let folder = folder.clone();
                async move {
                    (
                        sikemux_agents::skills::instructions_in(&folder),
                        files_in(&folder),
                    )
                }
            })
            .await;
        let _ = bench.update(cx, |bench, cx| {
            change_fields(bench, cx, |fields, _| {
                if let Some((reading, shown)) = &mut fields.reading {
                    if *reading == folder {
                        *shown = match &text {
                            Some(text) => Instructions::Read(
                                Rc::new(crate::reading::render(text)),
                                files.clone(),
                            ),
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

/// What a skill's folder holds besides its SKILL.md, folders ending in a slash.
fn files_in(folder: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut files: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
            (!name.starts_with('.') && name != "SKILL.md").then(|| {
                if folder {
                    format!("{name}/")
                } else {
                    name
                }
            })
        })
        .collect();
    files.sort();
    files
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

/// A skill as the page lists it: in the library every agent reads, or in one agent's own
/// folder, named as that agent is.
struct Listed<'a> {
    skill: &'a Skill,
    agent: Option<&'a str>,
    /// The agent's own skills folder, for one of its own.
    folder: Option<String>,
}

impl Listed<'_> {
    fn id(&self) -> String {
        match self.agent {
            None => self.skill.name.clone(),
            Some(_) => format!("own-{}", self.skill.path.to_string_lossy()),
        }
    }

    fn path(&self) -> String {
        self.skill.path.to_string_lossy().into_owned()
    }
}

/// Where a skill came from as a mark: its agent's, Sikemux's for one it ships, or a folder.
fn mark(bench: &Workbench, listed: &Listed, cx: &App) -> AnyElement {
    let agent = (listed.agent)
        .and_then(|label| (bench.reads.catalog.agents()).find(|entry| entry.label == label));
    match agent {
        Some(agent) => super::tile_of(ui::mark(&agent.kind, 16., cx), false, cx),
        None if listed.agent.is_none()
            && sikemux_agents::skills::is_built_in(&listed.skill.name) =>
        {
            super::tile(Icon::Logo, false, cx)
        }
        None => super::tile(Icon::Folder, false, cx),
    }
}

/// A skill's ⋯ menu: show its folder, and remove one from the library.
fn menu(listed: &Listed, busy: bool, this: &Entity<Workbench>) -> AnyElement {
    let id = listed.id();
    let path = listed.skill.path.clone();
    let removes = listed.agent.is_none().then(|| listed.skill.name.clone());
    let this = this.clone();
    let trigger = ui::IconButton::new(
        SharedString::from(format!("skill-more-{id}")),
        Icon::More,
        t!("More"),
    );
    let menu = ui::menu_button(
        SharedString::from(format!("skill-menu-{id}")),
        Anchor::BottomRight,
        trigger,
        move |mut popup, _, cx| {
            let path = path.clone();
            popup = popup.item(
                MenuRow::new(crate::i18n::tr(ui::SHOW_IN_FILES))
                    .icon(Icon::Folder)
                    .item(cx)
                    .on_click(move |_, _, cx| cx.reveal_path(&path)),
            );
            if let Some(name) = &removes {
                let (removing, name) = (this.clone(), name.clone());
                popup = popup.separator().item(
                    MenuRow::new(t!("Remove"))
                        .icon(Icon::Trash)
                        .danger(true)
                        .item(cx)
                        .disabled(busy)
                        .on_click(move |_, _, cx| {
                            let name = name.clone();
                            removing.update(cx, |bench, cx| {
                                run::<call::RemoveSkill>(
                                    bench,
                                    format!("remove:{name}"),
                                    Named { name },
                                    |fields| fields.reading = None,
                                    cx,
                                )
                            })
                        }),
                );
            }
            popup
        },
    );
    super::kept_menu(format!("skill-menu-holder-{}", listed.id()), menu)
}

/// The quiet word that warns a library skill shares its name with one agent's own.
fn clash(cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .text_size(crate::theme::ui_text(TEXT_2XS_H))
        .text_color(t.warn)
        .child(t!("Same name twice"))
        .into_any_element()
}

/// Gives one agent's own skill to every agent: a button, then Cancel and Move once asked.
fn give(listed: &Listed, fields: &Fields, this: &Entity<Workbench>) -> AnyElement {
    let path = listed.path();
    let busy = fields.busy;
    match fields.moving.as_deref() == Some(path.as_str()) {
        true => div()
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
                    let path = path.clone();
                    run::<call::AdoptSkill>(
                        bench,
                        format!("move:{path}"),
                        Located { path: path.into() },
                        |fields| {
                            fields.moving = None;
                            fields.reading = None;
                        },
                        cx,
                    )
                }),
            ))
            .into_any_element(),
        false => button(
            format!("skill-move-ask-{path}"),
            t!("Give to every agent"),
            ui::Variant::Outline,
            false,
            this,
            Rc::new(move |bench, _, cx| {
                let asked = path.clone();
                change_fields(bench, cx, |fields, _| fields.moving = Some(asked));
            }),
        )
        .into_any_element(),
    }
}

/// The line under a skill's name: what failed on it, what moving it does, or what it is for.
fn line(listed: &Listed, fields: &Fields, cx: &App) -> AnyElement {
    let path = listed.path();
    let at = match listed.agent {
        None => format!("remove:{}", listed.skill.name),
        Some(_) => format!("move:{path}"),
    };
    let failed = (fields.failure.as_ref())
        .filter(|(on, _)| *on == at)
        .map(|(_, message)| message.clone());
    match (failed, listed.agent) {
        (Some(message), _) => about(message, true, cx),
        (None, Some(agent)) if fields.moving.as_deref() == Some(path.as_str()) => about(
            t!(
                "Moves it out of {folder}, so {agent} outside Sikemux no longer has it.",
                folder = listed.folder.clone().unwrap_or_default(),
                agent = agent
            ),
            false,
            cx,
        ),
        (None, Some(agent)) => about(
            format!(
                "{} · {}",
                t!("{agent} only", agent = agent),
                listed.skill.description
            ),
            false,
            cx,
        ),
        (None, None) => about(listed.skill.description.clone(), false, cx),
    }
}

/// A skill's row, which opens it in the reader.
fn skill_row(
    bench: &Workbench,
    listed: &Listed,
    clashes: &[String],
    fields: &Fields,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let id = listed.id();
    let controls = div()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .when(
            listed.agent.is_none() && clashes.contains(&listed.skill.name),
            |controls| controls.child(clash(cx)),
        )
        .when(listed.agent.is_some(), |controls| {
            controls.child(give(listed, fields, this))
        })
        .child(rows::chevron(format!("skill-chevron-{id}"), false, cx))
        .child(menu(listed, fields.busy, this));
    let opening = this.clone();
    let folder = listed.skill.path.clone();
    div()
        .id(SharedString::from(format!("skill-row-{id}")))
        .hover(|row| row.bg(t.surface_hover))
        .clicks(move |_, _, cx| {
            let folder = folder.clone();
            opening.update(cx, |bench, cx| toggle_reading(bench, folder, cx))
        })
        .child(rows::row_parts(
            Some(mark(bench, listed, cx)),
            listed.skill.name.clone(),
            Some(line(listed, fields, cx)),
            controls,
            cx,
        ))
        .into_any_element()
}

/// One skill in place of the lists: what it is, when an agent uses it, where it lives, and its
/// instructions.
fn reader(
    bench: &Workbench,
    listed: &Listed,
    shown: &Instructions,
    clashes: &[String],
    fields: &Fields,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let closing = this.clone();
    let folder = listed.skill.path.clone();
    let back =
        div()
            .id("skill-back")
            .flex()
            .items_center()
            .gap(SPACE_1)
            .px(SPACE_4)
            .text_size(crate::theme::ui_text(TEXT_XS))
            .text_color(t.text_secondary)
            .hover(|style| style.text_color(t.text_primary))
            .clicks(move |_, _, cx| {
                let folder = folder.clone();
                closing.update(cx, |bench, cx| toggle_reading(bench, folder, cx))
            })
            .child(ui::icon(Icon::Chevron, 12.).with_transformation(
                gpui_kit::Transformation::rotate(gpui_kit::radians(std::f32::consts::PI)),
            ))
            .child(t!("Every skill"));
    let controls = div()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .when(
            listed.agent.is_none() && clashes.contains(&listed.skill.name),
            |controls| controls.child(clash(cx)),
        )
        .when(listed.agent.is_some(), |controls| {
            controls.child(give(listed, fields, this))
        })
        .child(menu(listed, fields.busy, this));
    let name = div()
        .font_weight(FontWeight::SEMIBOLD)
        .child(listed.skill.name.clone());
    let head = rows::card(
        false,
        rows::row_parts(
            Some(mark(bench, listed, cx)),
            name,
            Some(line(listed, fields, cx)),
            controls,
            cx,
        ),
        cx,
    );
    let text = |text: String| div().child(text).into_any_element();
    let files = match shown {
        Instructions::Read(_, files) if files.is_empty() => Some(t!("Only its SKILL.md").into()),
        Instructions::Read(_, files) => Some(files.join(", ")),
        _ => None,
    };
    let facts: Vec<(SharedString, AnyElement)> = [
        Some((
            t!("Use it when").into(),
            div()
                .text_color(t.text_primary)
                .child(listed.skill.description.clone())
                .into_any_element(),
        )),
        Some((
            t!("From").into(),
            div()
                .truncate()
                .font_family(crate::theme::mono_font())
                .child(listed.path())
                .into_any_element(),
        )),
        Some((
            t!("Agents").into(),
            text(match listed.agent {
                Some(agent) => t!("{agent} only", agent = agent),
                None => t!("Every agent").into(),
            }),
        )),
        files.map(|files| (t!("Comes with").into(), text(files))),
    ]
    .into_iter()
    .flatten()
    .collect();
    let details = div().px(SPACE_4).py(SPACE_1).children(
        facts
            .into_iter()
            .map(|(name, value)| super::fact(name, value, cx)),
    );
    let instructions = match shown {
        Instructions::Loading => about(t!("Reading its SKILL.md…"), false, cx),
        Instructions::Unreadable => about(t!("Its SKILL.md could not be read."), true, cx),
        Instructions::Read(doc, _) => {
            Read(format!("skill-text-{}", listed.id()).into(), doc.clone()).into_any_element()
        }
    };
    div()
        .flex()
        .flex_col()
        .gap(px(28.))
        .child(div().flex().flex_col().gap(SPACE_3).child(back).child(head))
        .child(rows::section(n!("Details"), None, None, false, details, cx))
        .child(rows::section(
            n!("Instructions"),
            None,
            None,
            false,
            div().px(SPACE_4).py(SPACE_3).child(instructions),
            cx,
        ))
        .children(listed.agent.map(|agent| {
            rows::note(
                t!(
                    "It lives in {agent}'s own folder, so Sikemux only reads it. Give it to every agent to edit it here.",
                    agent = agent
                ),
                cx,
            )
        }))
        .into_any_element()
}

pub fn render(
    bench: &Workbench,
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
    let shared: Vec<Listed> = (skills.iter())
        .map(|skill| Listed {
            skill,
            agent: None,
            folder: None,
        })
        .collect();
    let own: Vec<Listed> = overview
        .into_iter()
        .flat_map(|overview| &overview.own)
        .flat_map(|own| {
            let folder = own.folder.to_string_lossy().into_owned();
            own.skills.iter().map(move |skill| Listed {
                skill,
                agent: Some(own.agent.as_str()),
                folder: Some(folder.clone()),
            })
        })
        .collect();
    let searched = lit("Every agent") || lit("One agent only");
    let read = (fields.reading.as_ref())
        .filter(|_| !searched)
        .and_then(|(folder, shown)| {
            (shared.iter().chain(&own))
                .find(|listed| listed.skill.path == *folder)
                .map(|listed| (listed, shown))
        });
    if let Some((listed, shown)) = read {
        return reader(bench, listed, shown, clashes, fields, this, cx);
    }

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
        div().child(form).children(
            (shared.iter()).map(|listed| skill_row(bench, listed, clashes, fields, this, cx)),
        ),
        cx,
    );
    let own_section = (!own.is_empty()).then(|| {
        rows::section(
            n!("One agent only"),
            Some(own.len().to_string().into()),
            None,
            lit("One agent only"),
            div().children(
                (own.iter()).map(|listed| skill_row(bench, listed, clashes, fields, this, cx)),
            ),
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
