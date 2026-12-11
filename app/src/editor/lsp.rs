//! Language servers for the editor's files, run by the core: a file opens
//! with its language's server automatically unless disabled for its project, stays in
//! step as it is edited, and answers where a symbol is defined, implemented
//! and used.

use sikemux_view::prefs::PreferenceChange;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::str::FromStr;
use std::time::Duration;

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{DefinitionProvider, Rope, RopeExt};
use gpui_kit::{App, AppContext, Context, Task, Window};
use lsp_types::{LocationLink, Position, Range, ShowDocumentParams, Uri};
use sikemux_calls::call;
use sikemux_calls::lsp::LspChange;
use sikemux_calls::lsp::LspClaim;
use sikemux_calls::lsp::LspDocument;
use sikemux_calls::lsp::LspKind;
use sikemux_calls::lsp::LspLanguage;
use sikemux_calls::lsp::LspLocation;
use sikemux_calls::lsp::LspLocations;
use sikemux_calls::lsp::LspOpen;
use sikemux_calls::lsp::LspPos;
use sikemux_calls::lsp::LspProject;
use sikemux_calls::lsp::LspSave;
use sikemux_calls::lsp::LspServer;
use sikemux_calls::params::NoParams;
use tokio::sync::mpsc::UnboundedSender;

use super::FileKey;
use super::{Document, OpenAt};
use crate::core::{typed_call, Ask, CallError, Target};
use crate::hosts::Place;
use crate::toast;
use crate::workbench::Workbench;
use sikemux_wire::protocol::ErrorKind;

/// How long typing pauses before the server is sent the text.
const CHANGE_DEBOUNCE: Duration = Duration::from_millis(120);
/// The name a jump to a symbol is counted under; looking one up on hover is not a jump.
const GO_TO: &str = "editor.goTo";
/// What a symbol can lead to, asked in turn until one answers.
const KINDS: [LspKind; 4] = [
    LspKind::Definition,
    LspKind::Declaration,
    LspKind::TypeDefinition,
    LspKind::Implementation,
];

/// A file open with a language server, named as the core keeps it.
pub(super) struct Served {
    project: String,
    language: String,
    path: String,
    /// What the core knows this window's hold on the open file by, to claim it back
    /// after reconnecting.
    handle: String,
    version: u32,
    /// Sends the text to the server once typing pauses.
    sync: Task<()>,
    /// The symbol last held under the pointer with ⌘, which a ⌘-click then acts on.
    hovered: Rc<Cell<Option<Position>>>,
}

impl Served {
    pub(super) fn document(&self) -> LspDocument {
        LspDocument {
            project: self.project.clone(),
            language: self.language.clone(),
            path: self.path.clone(),
        }
    }
}

/// The server a file opens with, as the core names it, and the language id
/// the protocol knows the file by.
fn languages(path: &Path, cx: &App) -> Option<(String, String)> {
    let language = crate::file_icons::language(path.file_name()?.to_str()?, cx)?;
    Some(match language.as_str() {
        "jsx" => ("javascript".into(), "javascriptreact".into()),
        "tsx" => ("typescript".into(), "typescriptreact".into()),
        _ => (language.clone(), language),
    })
}

/// The folder of the open project holding `path`.
pub(super) fn project_of(bench: &Workbench, path: &Path) -> Option<String> {
    bench
        .projects()
        .iter()
        .filter(|project| path.starts_with(&project.path))
        .max_by_key(|project| project.path.as_os_str().len())
        .map(|project| project.path.to_string_lossy().into_owned())
}

/// Opens the file with its language's server when the core has one and language
/// servers are enabled for its project.
pub(super) fn attach(
    bench: &mut Workbench,
    path: PathBuf,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let Some(project) = project_of(bench, &path) else {
        return;
    };
    if !allowed(bench, &project) {
        return;
    }
    attach_in_project(bench, path, project, window, cx);
}

fn attach_in_project(
    bench: &mut Workbench,
    path: PathBuf,
    project: String,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let Some((language, language_id)) = languages(&path, cx) else {
        return;
    };
    let cached_languages = {
        let editors = bench.editors.read(cx);
        if editors.lsp_missing.contains(&language) {
            return;
        }
        editors.lsp_languages.clone()
    };
    if let Some(langs) = &cached_languages {
        if !langs.contains(&language) {
            return;
        }
    }
    let asks = bench.asks.clone();
    cx.spawn_in(window, async move |bench, cx| {
        let here = Target::here(&asks);
        if cached_languages.is_none() {
            let Ok(list) = here.request_typed::<call::LspLanguages>(NoParams {}).await else {
                return;
            };
            let langs: HashSet<String> = list.into_iter().collect();
            let served = langs.contains(&language);
            let _ = bench.update(cx, |bench, cx| {
                bench.editors.update(cx, |editors, _| {
                    editors.lsp_languages = Some(langs);
                });
            });
            if !served {
                return;
            }
        }
        let started = here.try_request_typed::<call::LspStart>(LspServer {
            project: project.clone(),
            language: language.clone(),
        });
        if let Err(error) = started.await {
            let _ = bench.update(cx, |bench, cx| report(bench, &language, error, path, cx));
            return;
        }
        let Ok(Some(content)) = bench.update(cx, |bench, cx| {
            let editors = bench.editors.read(cx);
            let document = editors.open.get(&FileKey::new(Place::This, path.clone()))?;
            if document.served.is_some() {
                return None;
            }
            Some(document.state.read(cx).value().to_string())
        }) else {
            return;
        };
        let name = path.to_string_lossy().into_owned();
        let opened = here.try_request_typed::<call::LspOpen>(LspOpen {
            document: LspDocument {
                project: project.clone(),
                language: language.clone(),
                path: name.clone(),
            },
            content,
            language_id: Some(language_id),
        });
        let handle = match opened.await {
            Ok(opened) => opened.handle,
            Err(error) => {
                let _ = bench.update(cx, |bench, cx| report(bench, &language, error, path, cx));
                return;
            }
        };
        let _ = bench.update(cx, |bench, cx| {
            let (asks, this, current) = (bench.asks.clone(), cx.weak_entity(), path.clone());
            bench.editors.update(cx, |editors, cx| {
                let Some(document) = editors.open.get_mut(&FileKey::new(Place::This, path)) else {
                    return;
                };
                let served = Served {
                    project,
                    language,
                    path: name,
                    handle,
                    version: 1,
                    sync: Task::ready(()),
                    hovered: Rc::new(Cell::new(None)),
                };
                let found = Rc::new(RefCell::new(Vec::new()));
                let definitions = Rc::new(Definitions {
                    asks,
                    document: served.document(),
                    found: found.clone(),
                    hovered: served.hovered.clone(),
                });
                document.state.update(cx, |state, _| {
                    let lsp = state.lsp_mut();
                    lsp.definition_provider = Some(definitions);
                    lsp.show_document = Some(Rc::new(
                        move |params: &ShowDocumentParams, window: &mut Window, cx: &mut App| {
                            crate::keymap::counted(GO_TO, cx);
                            let found = found.borrow().clone();
                            if found.len() > 1 {
                                let places = found.iter().filter_map(place).collect();
                                let _ = this.update(cx, |bench, cx| {
                                    super::peek(
                                        bench,
                                        &FileKey::new(Place::This, current.clone()),
                                        t!("Definitions"),
                                        places,
                                        cx,
                                    )
                                });
                                return true;
                            }
                            show_document(params, window, cx)
                        },
                    ));
                });
                document.served = Some(served);
            });
        });
    })
    .detach();
}

/// Says once why the file at `path` did not open with its language server,
/// offering to install a missing server the core knows how to and staying quiet
/// for servers that simply are not installed.
fn report(
    bench: &mut Workbench,
    language: &str,
    error: CallError,
    path: PathBuf,
    cx: &mut Context<Workbench>,
) {
    if error.gone {
        return;
    }
    if error.kind == Some(ErrorKind::LanguageServerMissing) {
        bench.editors.update(cx, |editors, _| {
            editors.lsp_missing.insert(language.to_owned());
        });
        let missing = error.detail.as_ref().and_then(|detail| {
            let install = &detail["install"];
            Some((
                detail["bin"].as_str()?.to_owned(),
                install["label"].as_str()?.to_owned(),
                install["byBrew"].as_bool()?,
            ))
        });
        let Some((bin, label, by_brew)) = missing else {
            return;
        };
        let said = format!("{language}:{error}");
        if !bench
            .editors
            .update(cx, |editors, _| editors.lsp_said.insert(said))
        {
            return;
        }
        if !by_brew {
            return offer_install(bench, language, &bin, &label, path, cx);
        }
        let (asks, language) = (bench.asks.clone(), language.to_owned());
        cx.spawn(async move |bench, cx| {
            let tools = Target::here(&asks).request_typed::<call::HostTools>(NoParams {});
            let brew = tools.await.is_ok_and(|tools| tools.brew);
            if brew {
                let _ = bench.update(cx, |bench, cx| {
                    offer_install(bench, &language, &bin, &label, path, cx);
                });
            }
        })
        .detach();
        return;
    }
    let said = format!("{language}:{error}");
    if !bench
        .editors
        .update(cx, |editors, _| editors.lsp_said.insert(said))
    {
        return;
    }
    bench.notify(
        toast::error(t!(
            "LSP {language} open: {error}",
            language = language,
            error = error
        )),
        cx,
    );
}

fn offer_install(
    bench: &mut Workbench,
    language: &str,
    bin: &str,
    label: &str,
    path: PathBuf,
    cx: &mut Context<Workbench>,
) {
    let (this, language, bin) = (cx.weak_entity(), language.to_owned(), bin.to_owned());
    let note = toast::info(t!(
        "{label} needs {bin}. Install it to enable go-to-definition and references.",
        label = label,
        bin = bin
    ))
    .action(move |_, _, cx| {
        let (this, language, path, note, bin) = (
            this.clone(),
            language.clone(),
            path.clone(),
            cx.entity(),
            bin.clone(),
        );
        Button::new("lsp-install")
            .label(t!("Install {bin}", bin = bin))
            .on_click(move |_, window, cx| {
                note.update(cx, |note, cx| note.dismiss(window, cx));
                let (language, path, bin) = (language.clone(), path.clone(), bin.clone());
                let _ = this.update(cx, |bench, cx| {
                    install(bench, language, bin, path, window, cx)
                });
            })
    });
    bench.notify(note, cx);
}

/// Has the core install the language's server, then opens the file with it again.
fn install(
    bench: &mut Workbench,
    language: String,
    bin: String,
    path: PathBuf,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let installing = language.clone();
    if !bench
        .editors
        .update(cx, |editors, _| editors.lsp_installing.insert(installing))
    {
        bench.notify(
            toast::info(t!("{bin} install already running", bin = bin)),
            cx,
        );
        return;
    }
    bench.notify(toast::info(t!("Installing {bin}…", bin = bin)), cx);
    let asked = Target::here(&bench.asks).request_typed::<call::LspInstall>(LspLanguage {
        language: language.clone(),
    });
    cx.spawn_in(window, async move |bench, cx| {
        let installed = asked.await;
        let _ = bench.update_in(cx, |bench, window, cx| {
            let landed = installed.is_ok();
            bench.editors.update(cx, |editors, _| {
                editors.lsp_installing.remove(&language);
                if landed {
                    editors.lsp_missing.remove(&language);
                    editors.lsp_said.clear();
                }
            });
            match installed {
                Ok(at) => {
                    bench.notify(
                        toast::success(t!("Installed {bin} at {at}", bin = bin, at = at)),
                        cx,
                    );
                    attach(bench, path, window, cx);
                }
                Err(error) => bench.notify(
                    toast::error(t!(
                        "{bin} install failed: {error}",
                        bin = bin,
                        error = error
                    )),
                    cx,
                ),
            }
        });
    })
    .detach();
}

/// Claims back the files this window had open with language servers, as the core lets go
/// of those not claimed soon after a connection drops, and opens again any it no longer has.
pub(super) fn claim(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    bench.editors.update(cx, |editors, _| {
        editors.lsp_languages = None;
        editors.lsp_missing.clear();
    });
    let handles: Vec<String> = (bench.editors.read(cx).open.values())
        .filter_map(|document| Some(document.served.as_ref()?.handle.clone()))
        .collect();
    if handles.is_empty() {
        return;
    }
    let asks = bench.asks.clone();
    cx.spawn(async move |bench, cx| {
        let claimed = Target::here(&asks).request_typed::<call::LspClaim>(LspClaim { handles });
        let claimed = claimed.await.unwrap_or_default();
        let _ = bench.update(cx, |bench, cx| {
            let (lost, window) = bench.editors.update(cx, |editors, _| {
                let mut lost = Vec::new();
                for (key, document) in &mut editors.open {
                    if (document.served.as_ref())
                        .is_some_and(|served| !claimed.contains(&served.handle))
                    {
                        document.served = None;
                        lost.push(key.path.clone());
                    }
                }
                (lost, editors.window)
            });
            let Some(window) = window else {
                return;
            };
            cx.spawn(async move |this, cx| {
                let _ = window.update(cx, |_, window, cx| {
                    let _ = this.update(cx, |bench, cx| {
                        for path in lost {
                            attach(bench, path, window, cx);
                        }
                    });
                });
            })
            .detach();
        });
    })
    .detach();
}

/// Sends the server the file's text once typing pauses.
pub(super) fn changed(document: &mut Document, asks: &UnboundedSender<Ask>, cx: &mut App) {
    let Some(served) = document.served.as_mut() else {
        return;
    };
    served.version += 1;
    let (document_of, version) = (served.document(), served.version);
    let (asks, state) = (asks.clone(), document.state.clone());
    served.sync = cx.spawn(async move |cx| {
        cx.background_executor().timer(CHANGE_DEBOUNCE).await;
        let content = state.read_with(cx, |state, _| state.value().to_string());
        let asked = Target::here(&asks).request_typed::<call::LspChange>(LspChange {
            document: document_of,
            content,
            version,
        });
        let _ = asked.await;
    });
}

pub(super) fn saved(document: &Document, content: &str, asks: &UnboundedSender<Ask>) {
    if let Some(served) = &document.served {
        let _ = asks.send(typed_call::<call::LspSave>(LspSave {
            document: served.document(),
            content: Some(content.to_owned()),
        }));
    }
}

/// Lets the server go of a file no editor holds any more.
pub(super) fn closed(document: &Document, asks: &UnboundedSender<Ask>) {
    if let Some(served) = &document.served {
        let _ = asks.send(typed_call::<call::LspClose>(served.document()));
    }
}

fn remember_trust(bench: &Workbench, project: String, allowed: bool) {
    let mut trusted = bench.preferences().language_server_trust.clone();
    trusted.insert(project, allowed);
    crate::settings::set(bench, PreferenceChange::LanguageServerTrust(trusted));
}

/// Whether `project`'s language servers may run (on by default unless turned off).
pub(crate) fn allowed(bench: &Workbench, project: &str) -> bool {
    bench
        .preferences()
        .language_server_trust
        .get(project)
        .copied()
        .unwrap_or(true)
}

/// Enables `project`'s language servers for open and future files, or stops them now and
/// keeps them stopped.
pub(crate) fn allow(
    bench: &mut Workbench,
    project: String,
    allowed: bool,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    remember_trust(bench, project.clone(), allowed);
    if !allowed {
        let _ = bench.asks.send(typed_call::<call::LspStop>(LspProject {
            project: project.clone(),
        }));
        bench.editors.update(cx, |editors, cx| {
            for document in editors.open.values_mut() {
                if document
                    .served
                    .as_ref()
                    .is_some_and(|served| served.project == project)
                {
                    document.served = None;
                    document.state.update(cx, |state, _| {
                        let lsp = state.lsp_mut();
                        lsp.definition_provider = None;
                        lsp.show_document = None;
                    });
                }
            }
        });
        return;
    }
    let paths: Vec<PathBuf> = bench
        .editors
        .read(cx)
        .open
        .iter()
        .filter(|(key, document)| {
            key.place == Place::This
                && document.served.is_none()
                && project_of(bench, &key.path).as_deref() == Some(project.as_str())
        })
        .map(|(key, _)| key.path.clone())
        .collect();
    for path in paths {
        attach_in_project(bench, path, project.clone(), window, cx);
    }
}

/// Opens a definition through editor.openAt, so ⌘[ comes back from it.
fn show_document(params: &ShowDocumentParams, window: &mut Window, cx: &mut App) -> bool {
    let Some(path) = file_path(&params.uri) else {
        return false;
    };
    let start = params
        .selection
        .map(|range| range.start)
        .unwrap_or_default();
    let at = OpenAt {
        path,
        line: start.line,
        column: Some(start.character),
    };
    window.dispatch_action(Box::new(at), cx);
    true
}

fn place(link: &LocationLink) -> Option<OpenAt> {
    let start = link.target_selection_range.start;
    Some(OpenAt {
        path: file_path(&link.target_uri)?,
        line: start.line,
        column: Some(start.character),
    })
}

/// The file a `file://` URI names, its escapes undone.
fn file_path(uri: &Uri) -> Option<PathBuf> {
    if uri.scheme().map(|scheme| scheme.as_str()) != Some("file") {
        return None;
    }
    let escaped = uri.path().as_str().as_bytes();
    let mut bytes = Vec::with_capacity(escaped.len());
    let mut at = 0;
    while let Some(&here) = escaped.get(at) {
        let hex = escaped
            .get(at + 1..at + 3)
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match (here, hex) {
            (b'%', Some(byte)) => {
                bytes.push(byte);
                at += 3;
            }
            (byte, _) => {
                bytes.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8(bytes).ok().map(PathBuf::from)
}

/// Where a symbol leads, as the core's language server says. The places
/// last found are kept, since the editor jumps to the first of them alone.
struct Definitions {
    asks: UnboundedSender<Ask>,
    document: LspDocument,
    found: Rc<RefCell<Vec<LocationLink>>>,
    hovered: Rc<Cell<Option<Position>>>,
}

impl DefinitionProvider for Definitions {
    fn definitions(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Vec<LocationLink>>> {
        let position = text.offset_to_position(offset);
        self.hovered.set(Some(position));
        let (asks, document) = (self.asks.clone(), self.document.clone());
        let asked = cx.background_spawn(async move {
            for kind in KINDS {
                let found = (Target::here(&asks))
                    .request_typed::<call::LspLocations>(LspLocations {
                        document: document.clone(),
                        line: position.line,
                        character: position.character,
                        kind,
                    })
                    .await
                    .map_err(anyhow::Error::msg)?;
                let links: Vec<LocationLink> = found.iter().filter_map(link).collect();
                if !links.is_empty() {
                    return Ok(links);
                }
            }
            anyhow::Ok(Vec::new())
        });
        let found = self.found.clone();
        cx.spawn(async move |_| {
            let links = asked.await?;
            found.replace(links.clone());
            Ok(links)
        })
    }
}

/// Where a ⌘⇧-click's symbol is used, or a ⌥⌘-click's is implemented, as on the Mac: uses are
/// always listed, and one implementation is gone to. Says whether the click was the server's.
pub(super) fn navigate(
    bench: &mut Workbench,
    key: &FileKey,
    references: bool,
    cx: &mut Context<Workbench>,
) -> bool {
    let Some(served) =
        (bench.editors.read(cx).open.get(key)).and_then(|document| document.served.as_ref())
    else {
        return false;
    };
    let Some(position) = served.hovered.get() else {
        return false;
    };
    crate::keymap::counted(GO_TO, cx);
    let (kind, none_found) = if references {
        (LspKind::References, t!("No references found"))
    } else {
        (LspKind::Implementation, t!("No implementation found"))
    };
    let asked = Target::here(&bench.asks).request_typed::<call::LspLocations>(LspLocations {
        document: served.document(),
        line: position.line,
        character: position.character,
        kind,
    });
    let key = key.clone();
    cx.spawn(async move |bench, cx| {
        let found = asked.await.unwrap_or_default();
        let mut places: Vec<OpenAt> = found
            .iter()
            .filter_map(link)
            .filter_map(|link| place(&link))
            .collect();
        places.dedup_by(|a, b| a.path == b.path && a.line == b.line && a.column == b.column);
        let _ = bench.update(cx, |bench, cx| match (references, places.len()) {
            (_, 0) => bench.notify(toast::info(none_found), cx),
            (false, 1) => super::go(bench, places.remove(0), cx),
            (true, _) => super::peek(bench, &key, t!("References"), places, cx),
            (false, _) => super::peek(bench, &key, t!("Implementations"), places, cx),
        });
    })
    .detach();
    true
}

fn link(location: &LspLocation) -> Option<LocationLink> {
    let target_uri = Uri::from_str(&location.uri).ok()?;
    let position = |at: &LspPos| Position::new(at.line, at.character);
    let range = Range::new(
        position(&location.range.start),
        position(&location.range.end),
    );
    Some(LocationLink {
        origin_selection_range: None,
        target_uri,
        target_range: range,
        target_selection_range: range,
    })
}
