//! The bar under an editor: the project's problems as its language servers
//! report them, and the outline of the file in front.

use crate::ui::Clicks;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, ClipboardItem, Context, Entity, Hsla, InteractiveElement,
    IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled,
};
use sikemux_calls::call;
use sikemux_calls::lsp::LspDiagnostic;
use sikemux_calls::lsp::LspDiagnosticSeverity;
use sikemux_calls::lsp::LspDocumentSymbol;
use sikemux_calls::lsp::LspPath;

use super::{go, OpenAt};
use crate::core::Target;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_1, SPACE_2, SPACE_2H, SPACE_3, TEXT_XS};
use crate::to_agent;
use crate::ui;
use crate::workbench::Workbench;

/// How deep the outline indents before it stops.
const MAX_DEPTH: usize = 16;

/// What the bar under the editors shows, and what it last read.
#[derive(Default)]
pub(super) struct Insights {
    open: bool,
    tab: Tab,
    /// Every file's problems, as its language server last reported them.
    problems: BTreeMap<String, Vec<Problem>>,
    outline: Outline,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Tab {
    #[default]
    Problems,
    Outline,
}

struct Problem {
    line: u32,
    character: u32,
    severity: u8,
    /// The severity as the language server named it, or "problem" without one.
    kind: &'static str,
    message: SharedString,
    code: Option<SharedString>,
    /// What reported it, such as the server or its checker.
    source: Option<SharedString>,
}

#[derive(Default)]
enum Outline {
    #[default]
    Unavailable,
    Loading(PathBuf),
    Failed,
    Symbols(PathBuf, Vec<Symbol>),
}

struct Symbol {
    depth: usize,
    name: SharedString,
    detail: Option<SharedString>,
    kind: &'static str,
    line: u32,
    character: u32,
}

/// Reads again the problems of files whose language server said they changed.
pub(super) fn diagnostics_changed(
    bench: &mut Workbench,
    paths: &[String],
    cx: &mut Context<Workbench>,
) {
    for path in paths {
        let (asks, path, editors) = (bench.asks.clone(), path.clone(), bench.editors.downgrade());
        cx.spawn(async move |_, cx| {
            let asked = Target::here(&asks)
                .request_typed::<call::LspDiagnostics>(LspPath { path: path.clone() });
            let Ok(read) = asked.await else {
                return;
            };
            let problems: Vec<Problem> = read
                .iter()
                .flat_map(|payload| &payload.diagnostics)
                .map(problem)
                .collect();
            let _ = editors.update(cx, |editors, cx| {
                let insights = &mut editors.insights;
                match problems.is_empty() {
                    true => insights.problems.remove(&path),
                    false => insights.problems.insert(path, problems),
                };
                cx.notify();
            });
        })
        .detach();
    }
}

fn problem(diagnostic: &LspDiagnostic) -> Problem {
    let start = &diagnostic.range.start;
    let (severity, kind) = match diagnostic.severity {
        Some(LspDiagnosticSeverity::Error) => (0, "error"),
        Some(LspDiagnosticSeverity::Warning) => (1, "warning"),
        Some(LspDiagnosticSeverity::Information) => (2, "information"),
        Some(LspDiagnosticSeverity::Hint) => (3, "hint"),
        None => (3, "problem"),
    };
    Problem {
        line: start.line,
        character: start.character,
        severity,
        kind,
        message: diagnostic.message.clone().into(),
        code: diagnostic.code.clone().map(SharedString::from),
        source: diagnostic.source.clone().map(SharedString::from),
    }
}

/// Asks the language server of the editor of `path` for its outline.
fn read_outline(bench: &mut Workbench, path: &Path, cx: &mut App) {
    let params = (bench
        .editors
        .read(cx)
        .open
        .get(&super::FileKey::new(Place::This, path)))
    .and_then(|document| Some(document.served.as_ref()?.document()));
    let outline = match params {
        Some(_) => Outline::Loading(path.to_owned()),
        None => Outline::Unavailable,
    };
    bench.editors.update(cx, |editors, cx| {
        editors.insights.outline = outline;
        cx.notify();
    });
    let Some(params) = params else {
        return;
    };
    let (asks, path, editors) = (
        bench.asks.clone(),
        path.to_owned(),
        bench.editors.downgrade(),
    );
    cx.spawn(async move |cx| {
        let read = Target::here(&asks)
            .request_typed::<call::LspSymbols>(params)
            .await;
        let _ = editors.update(cx, |editors, cx| {
            let outline = &mut editors.insights.outline;
            if !matches!(outline, Outline::Loading(asked) if *asked == path) {
                return;
            }
            *outline = match read {
                Ok(symbols) => {
                    let mut flat = Vec::new();
                    flatten(&symbols, 0, &mut flat);
                    Outline::Symbols(path, flat)
                }
                Err(_) => Outline::Failed,
            };
            cx.notify();
        });
    })
    .detach();
}

fn flatten(symbols: &[LspDocumentSymbol], depth: usize, flat: &mut Vec<Symbol>) {
    for symbol in symbols {
        let start = &symbol.selection_range.start;
        flat.push(Symbol {
            depth: depth.min(MAX_DEPTH),
            name: symbol.name.clone().into(),
            detail: symbol.detail.clone().map(SharedString::from),
            kind: kind_word(symbol.kind),
            line: start.line,
            character: start.character,
        });
        flatten(&symbol.children, depth + 1, flat);
    }
}

/// A symbol's kind as the protocol numbers them, in a word.
fn kind_word(kind: u32) -> &'static str {
    match kind {
        1 => n!("file"),
        2 => n!("module"),
        3 => n!("namespace"),
        4 => n!("package"),
        5 => n!("class"),
        6 => n!("method"),
        7 => n!("property"),
        8 => n!("field"),
        9 => n!("constructor"),
        10 => n!("enum"),
        11 => n!("interface"),
        12 => n!("function"),
        13 => n!("variable"),
        14 => n!("constant"),
        15 => n!("string"),
        16 => n!("number"),
        17 => n!("boolean"),
        18 => n!("array"),
        19 => n!("object"),
        20 => n!("key"),
        21 => n!("null"),
        22 => n!("member"),
        23 => n!("struct"),
        24 => n!("event"),
        25 => n!("operator"),
        26 => n!("type"),
        _ => n!("symbol"),
    }
}

fn severity_colour(severity: u8, t: &Tokens) -> Hsla {
    match severity {
        0 => t.danger,
        1 => t.warn,
        2 => t.accent,
        _ => t.text_secondary,
    }
}

/// The bar under the editor of `path`: collapsed to its header, or open on
/// the project's problems or the file's outline.
pub(super) fn bar(
    bench: &Workbench,
    this: &Entity<Workbench>,
    path: &Path,
    project: Option<&Path>,
    cx: &App,
) -> impl IntoElement {
    let t = Tokens::get(cx).clone();
    let insights = &bench.editors.read(cx).insights;
    let in_project =
        |file: &str| project.is_none_or(|project| Path::new(file).starts_with(project));
    let mut problems: Vec<(&str, &Problem)> = insights
        .problems
        .iter()
        .filter(|(file, _)| in_project(file))
        .flat_map(|(file, problems)| problems.iter().map(move |problem| (file.as_str(), problem)))
        .collect();
    problems
        .sort_by_key(|(file, problem)| (problem.severity, *file, problem.line, problem.character));
    let tab = |id: &'static str, label: SharedString, shown: Tab| {
        let (this, path) = (this.clone(), path.to_owned());
        let chosen = insights.open && insights.tab == shown;
        div()
            .id(id)
            .px(SPACE_2)
            .h(px(22.))
            .flex()
            .items_center()
            .rounded(theme::radius_2())
            .cursor_pointer()
            .text_color(if chosen {
                t.text_primary
            } else {
                t.text_tertiary
            })
            .when(chosen, |tab| tab.bg(t.surface_chosen))
            .clicks(move |_, _, cx| {
                this.update(cx, |bench, cx| {
                    let outline = bench.editors.update(cx, |editors, cx| {
                        let insights = &mut editors.insights;
                        insights.open = !(insights.open && insights.tab == shown);
                        insights.tab = shown;
                        cx.notify();
                        insights.open && shown == Tab::Outline
                    });
                    if outline {
                        read_outline(bench, &path, cx);
                    }
                })
            })
            .child(label)
    };
    let header = div()
        .flex()
        .items_center()
        .gap(SPACE_1)
        .h(px(29.))
        .px(SPACE_2)
        .border_t(crate::theme::border())
        .border_color(t.border)
        .child(tab(
            "insights-problems",
            t!("Problems {count}", count = problems.len()).into(),
            Tab::Problems,
        ))
        .child(tab("insights-outline", t!("Outline").into(), Tab::Outline))
        .child(div().flex_1())
        .when(insights.open && insights.tab == Tab::Outline, |header| {
            let (this, path) = (this.clone(), path.to_owned());
            header.child(
                ui::IconButton::new("outline-refresh", Icon::Refresh, t!("Refresh the outline"))
                    .small()
                    .on_click(move |_, _, cx| {
                        this.update(cx, |bench, cx| read_outline(bench, &path, cx))
                    }),
            )
        })
        .child({
            let this = this.clone();
            ui::IconButton::new(
                "insights-toggle",
                if insights.open {
                    Icon::ArrowDown
                } else {
                    Icon::ArrowUp
                },
                if insights.open {
                    t!("Hide")
                } else {
                    t!("Show")
                },
            )
            .small()
            .on_click(move |_, _, cx| {
                this.update(cx, |bench, cx| {
                    bench.editors.update(cx, |editors, cx| {
                        editors.insights.open ^= true;
                        cx.notify();
                    })
                })
            })
        });
    let body = insights.open.then(|| {
        let rows: Vec<AnyElement> = match insights.tab {
            Tab::Problems => problems
                .iter()
                .enumerate()
                .map(|(index, (file, problem))| {
                    let at = OpenAt {
                        path: PathBuf::from(file),
                        line: problem.line,
                        column: Some(problem.character),
                    };
                    let place = format!(
                        "{}:{}:{}",
                        project
                            .and_then(|project| Path::new(file).strip_prefix(project).ok())
                            .unwrap_or(Path::new(file))
                            .display(),
                        problem.line + 1,
                        problem.character + 1
                    );
                    row(this, ("problem", index), at.clone(), &t)
                        .context_menu(ui::menu(problem_menu(this, at, problem, project)))
                        .child(
                            div()
                                .size(px(7.))
                                .rounded_full()
                                .bg(severity_colour(problem.severity, &t)),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .text_color(t.text_primary)
                                .child(problem.message.clone()),
                        )
                        .children(
                            problem
                                .code
                                .clone()
                                .map(|code| div().text_color(t.text_tertiary).child(code)),
                        )
                        .child(div().text_color(t.text_tertiary).child(place))
                        .into_any_element()
                })
                .collect(),
            Tab::Outline => match &insights.outline {
                Outline::Symbols(file, symbols) if file == path => symbols
                    .iter()
                    .enumerate()
                    .map(|(index, symbol)| {
                        let at = OpenAt {
                            path: file.clone(),
                            line: symbol.line,
                            column: Some(symbol.character),
                        };
                        row(this, ("symbol", index), at, &t)
                            .pl(px(12. + 14. * symbol.depth as f32))
                            .child(
                                div()
                                    .text_color(t.text_tertiary)
                                    .child(crate::i18n::tr(symbol.kind)),
                            )
                            .child(div().text_color(t.text_primary).child(symbol.name.clone()))
                            .children(symbol.detail.clone().map(|detail| {
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(t.text_tertiary)
                                    .child(detail)
                            }))
                            .child(div().flex_1())
                            .child(
                                div()
                                    .text_color(t.text_tertiary)
                                    .child((symbol.line + 1).to_string()),
                            )
                            .into_any_element()
                    })
                    .collect(),
                outline => {
                    let name = path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let said = match outline {
                        Outline::Loading(_) => t!("Loading outline…").to_owned(),
                        Outline::Failed => {
                            t!("The language server could not provide an outline").to_owned()
                        }
                        Outline::Symbols(..) => t!("No symbols in {name}", name = name),
                        Outline::Unavailable => {
                            t!("Outline is unavailable for this file").to_owned()
                        }
                    };
                    vec![div()
                        .px(SPACE_3)
                        .py(SPACE_2)
                        .text_color(t.text_tertiary)
                        .child(said)
                        .into_any_element()]
                }
            },
        };
        div()
            .id("insights-rows")
            .flex()
            .flex_col()
            .h(px(230.))
            .min_h(px(120.))
            .overflow_y_scroll()
            .children(rows)
    });
    div()
        .flex()
        .flex_col()
        .font_family(theme::mono_font())
        .text_size(crate::theme::ui_text(TEXT_XS))
        .child(header)
        .children(body)
}

/// What a right click on a problem offers: going to it, copying what it says, or handing it to
/// an agent, as the Mac's does.
fn problem_menu(
    this: &Entity<Workbench>,
    at: OpenAt,
    problem: &Problem,
    project: Option<&Path>,
) -> impl Fn(
    gpui_kit::component::menu::PopupMenu,
    &mut gpui_kit::Window,
    &mut Context<gpui_kit::component::menu::PopupMenu>,
) -> gpui_kit::component::menu::PopupMenu
       + 'static {
    let this = this.clone();
    let message = problem.message.clone();
    let delivery = delivery(problem, &at, project);
    move |popup, window, cx| {
        let (go_to, at) = (this.clone(), at.clone());
        let message = message.clone();
        let popup = popup
            .item(
                PopupMenuItem::new(t!("Go to Problem"))
                    .icon(Icon::Editor)
                    .on_click(move |_, _, cx| {
                        let at = at.clone();
                        go_to.update(cx, |bench, cx| go(bench, at, cx))
                    }),
            )
            .item(
                PopupMenuItem::new(t!("Copy Message"))
                    .icon(Icon::Copy)
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(message.to_string()))
                    }),
            )
            .separator();
        to_agent::submenu_with_text(
            popup,
            t!("Send to Agent…"),
            this.downgrade(),
            delivery.clone(),
            window,
            cx,
        )
    }
}

/// A problem as an agent is told it: what it is, where, and what reported it, then its message.
fn delivery(problem: &Problem, at: &OpenAt, project: Option<&Path>) -> String {
    let file = project
        .and_then(|project| at.path.strip_prefix(project).ok())
        .filter(|relative| !relative.as_os_str().is_empty())
        .or_else(|| at.path.file_name().map(Path::new))
        .unwrap_or(&at.path);
    let mut kind = problem.kind.to_owned();
    if let Some(first) = kind.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    let source: Vec<&str> = [problem.source.as_deref(), problem.code.as_deref()]
        .into_iter()
        .flatten()
        .collect();
    let from = match source.is_empty() {
        true => String::new(),
        false => format!(" from {}", source.join(" ")),
    };
    let message = match problem.message.contains('\n') {
        true => to_agent::code_fence(&problem.message),
        false => problem.message.to_string(),
    };
    format!(
        "{kind} at {}:{}:{}{from}:\n\n{message}\n",
        file.display(),
        problem.line + 1,
        problem.character + 1,
    )
}

/// A row that takes the editor to `at` when clicked.
fn row(
    this: &Entity<Workbench>,
    id: (&'static str, usize),
    at: OpenAt,
    t: &Tokens,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let this = this.clone();
    let hover = t.surface_hover;
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(SPACE_2H)
        .h(px(24.))
        .px(SPACE_3)
        .hover(move |style| style.bg(hover))
        .clicks(move |_, _, cx| {
            let at = at.clone();
            this.update(cx, |bench, cx| go(bench, at, cx))
        })
}
