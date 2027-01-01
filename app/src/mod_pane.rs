//! A mod's page on a desk: the page of a panel the person or an agent made, read from the core,
//! filling the desk on the app's ground, and read again whenever the mod's files move. Its page reaches
//! the core through `window.sikemux`, the bridge in `bridge.js`: what it reads and writes is the
//! core's to allow, and a watch reads again only when what it reads moves, while the page shows.
//! A page out of sight a while is thrown away and drawn again from its data when it shows.

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::{Duration, Instant};

use gpui_kit::{
    div, AnyElement, App, AppContext, Context, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, Styled, WeakEntity, Window,
};
use serde::Serialize;
use serde_json::{json, Value};
use sikemux_calls::mods::follows;
pub use sikemux_calls::mods::Moved;
use sikemux_view::layout::PaneKind;

use crate::core::Target;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::page_view::{PageEvent, Room};
use crate::theme::{Tokens, TEXT_XS};
use crate::workbench::Workbench;
use crate::{page_view, theme};
use sikemux_calls::call;
use sikemux_calls::mods::AllowParams;
use sikemux_calls::mods::BadgeParams;
use sikemux_calls::mods::BridgeParams;
use sikemux_calls::mods::BridgeWrite;
use sikemux_calls::mods::ModAsk;
use sikemux_calls::mods::ModBatchParams;
use sikemux_calls::mods::ModChange;
use sikemux_calls::mods::ModParams;

const BRIDGE: &str = include_str!("mod_pane/bridge.js");
/// How long a burst of changes gathers before the watches it moved read again.
const GATHER: Duration = Duration::from_millis(300);
const MAX_WATCHES: usize = 32;
const MAX_PARAMS_BYTES: usize = 16 * 1024;
/// Room for a document at the core's 60 KiB limit and the names around it.
const MAX_DATA_PARAMS_BYTES: usize = 64 * 1024;
const MAX_VIEW_BYTES: usize = 16 * 1024;
/// How many pages out of sight stay alive, the latest put out of sight first, however long.
const LIVE_HIDDEN: usize = 3;
/// How long any other page out of sight stays alive.
const DROP_AFTER: Duration = Duration::from_secs(5 * 60);

/// What a page is given back when it is drawn again after being thrown away.
#[derive(Default, Serialize)]
struct Kept {
    /// What the page kept with `sikemux.view.set`, as JSON.
    view: Option<String>,
    /// Where the page was scrolled when it went out of sight.
    scroll: Option<[f64; 2]>,
}

pub struct Watched {
    name: String,
    params: Value,
    /// The last answer the page was given, hashed, so an unchanged one is not sent again.
    last: Option<u64>,
    dirty: bool,
    reading: bool,
}

pub struct ModPane {
    /// The mod's id, its folder's name.
    pub id: String,
    pub core: Target,
    focus: FocusHandle,
    /// The folder of the project of the agent whose desk the page last showed on.
    project: Option<String>,
    /// The agent whose desk the page last showed on.
    desk: Option<String>,
    bench: WeakEntity<Workbench>,
    page: Option<page_view::View>,
    problem: Option<SharedString>,
    reading: bool,
    /// Whether a desk in sight shows the page.
    shown: bool,
    /// When the page last went out of sight, while it is.
    hidden_since: Option<Instant>,
    kept: Kept,
    /// The mod's data changed while the pane was not shown, so who changed it is read on showing.
    change_stale: bool,
    /// The mod's files moved while the pane was not shown.
    stale: bool,
    watches: BTreeMap<u64, Watched>,
    gathering: bool,
    /// Counts the pages shown, so an answer meant for one shown before is dropped.
    generation: u64,
    /// The writes and origins the person was last asked to allow on opening the page, so the
    /// page reading again does not ask again.
    asked: Option<(Vec<String>, Vec<String>)>,
    /// The last change to the mod's data, when an agent made it.
    change: Option<ModChange>,
    /// Why undoing that change failed.
    undo_failed: Option<SharedString>,
}

impl ModPane {
    pub fn new(
        id: String,
        core: Target,
        bench: WeakEntity<Workbench>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            id,
            core,
            focus: cx.focus_handle(),
            project: None,
            desk: None,
            bench,
            page: None,
            problem: None,
            reading: false,
            shown: false,
            hidden_since: None,
            kept: Kept::default(),
            change_stale: false,
            stale: true,
            watches: BTreeMap::new(),
            gathering: false,
            generation: 0,
            asked: None,
            change: None,
            undo_failed: None,
        }
    }

    pub(crate) fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// Whether the page shows on the desk of `agent`.
    pub fn shows_on(&self, agent: &str) -> bool {
        self.shown && self.desk.as_deref() == Some(agent)
    }

    /// Shows the page on the desk of `agent`, of the others in sight with the same mod.
    pub fn move_to(&mut self, agent: &str) {
        self.desk = Some(agent.to_owned());
    }

    /// Shows the page on the desk of `agent`, for the project at `project`, which its watches read
    /// again when it changed.
    fn show_on(&mut self, agent: &str, project: Option<String>, cx: &mut Context<Self>) {
        self.move_to(agent);
        if self.project != project {
            self.project = project;
            for watch in self.watches.values_mut() {
                watch.dirty = true;
            }
            self.gather(cx);
        }
        self.show(cx);
    }

    fn show(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.shown, true) {
            return;
        }
        self.hidden_since = None;
        if self.page.is_some() && std::mem::take(&mut self.change_stale) {
            self.read_change(cx);
        }
        self.run("__sikemux.shown(true)");
        self.gather(cx);
        cx.notify();
    }

    /// Puts the pane out of sight, and asks the workbench to let go of the pages kept too long
    /// once this one may be among them. Answers whether it was shown.
    pub fn hide(&mut self, cx: &mut Context<Self>) -> bool {
        if !std::mem::replace(&mut self.shown, false) {
            return false;
        }
        let since = Instant::now();
        self.hidden_since = Some(since);
        self.run("__sikemux.shown(false)");
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DROP_AFTER).await;
            let still_hidden = this.read_with(cx, |pane, _| {
                (pane.hidden_since == Some(since)).then(|| pane.bench.clone())
            });
            if let Ok(Some(bench)) = still_hidden {
                let _ = bench.update(cx, |bench, cx| bench.drop_mod_pages(cx));
            }
        })
        .detach();
        true
    }

    /// When the pane's page went out of sight, while it is out of sight and alive.
    fn live_hidden_since(&self) -> Option<Instant> {
        self.hidden_since.filter(|_| self.page.is_some())
    }

    /// Lets go of the page and what it watches, so its web view and the process behind it go;
    /// the page is read and drawn again when the pane shows.
    fn drop_page(&mut self) {
        if self.page.take().is_none() {
            return;
        }
        self.watches.clear();
        self.generation += 1;
        self.stale = true;
    }

    /// The mod's files moved: reads its page again now, or once it shows.
    pub fn files_moved(&mut self, cx: &mut Context<Self>) {
        self.stale = true;
        if self.shown {
            cx.notify();
        }
    }

    /// Something a watch may read moved: the watches that read it read again once the pane shows.
    pub fn moved(&mut self, moved: Moved, cx: &mut Context<Self>) {
        if self.page.is_none() {
            return;
        }
        let mut any = false;
        for watch in self.watches.values_mut() {
            if follows(&watch.name) == Some(moved) {
                watch.dirty = true;
                any = true;
            }
        }
        if any {
            self.gather(cx);
        }
    }

    /// The mod's data in `collections` changed, or in any of them without: the data watches
    /// on those read again once the pane shows.
    pub fn data_moved(&mut self, collections: Option<&[&str]>, cx: &mut Context<Self>) {
        if self.page.is_none() {
            self.change_stale = true;
            return;
        }
        match self.shown {
            true => self.read_change(cx),
            false => self.change_stale = true,
        }
        let mut any = false;
        for watch in self.watches.values_mut() {
            let collection = watch
                .params
                .get("collection")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if watch.name == "data" && collections.is_none_or(|moved| moved.contains(&collection)) {
                watch.dirty = true;
                any = true;
            }
        }
        if any {
            self.gather(cx);
        }
    }

    pub fn retheme(&self, cx: &Context<Self>) {
        let rule = serde_json::to_string(&theme_rule(cx)).unwrap_or_default();
        self.run(&format!(
            "(()=>{{const style=document.getElementById(\"sikemux-theme\");if(style)style.textContent={rule};}})()"
        ));
    }

    fn run(&self, script: &str) {
        if let Some(page) = &self.page {
            page.run(script);
        }
    }

    fn read_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.reading || !self.stale {
            return;
        }
        self.reading = true;
        self.stale = false;
        let answer = self.core.request_typed::<call::ModPage>(ModParams {
            id: self.id.clone(),
        });
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update_in(cx, |pane, window, cx| {
                pane.reading = false;
                match answer {
                    Ok(answer) => {
                        pane.problem = None;
                        pane.present(&answer.html, window, cx);
                        if let Some(asking) = answer.ask {
                            pane.ask_on_open(asking, cx);
                        }
                    }
                    Err(problem) => pane.problem = Some(problem.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Reads who made the last change to the mod's data, for the bar that offers to undo it.
    fn read_change(&mut self, cx: &mut Context<Self>) {
        let read = self.core.request_typed::<call::ModChanged>(ModParams {
            id: self.id.clone(),
        });
        cx.spawn(async move |this, cx| {
            let change = read.await.ok().flatten();
            let _ = this.update(cx, |pane, cx| {
                pane.undo_failed = None;
                pane.change = change;
                cx.notify();
            });
        })
        .detach();
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        let Some(change) = self.change.as_ref() else {
            return;
        };
        let undo = self
            .core
            .request_typed::<call::UndoModChange>(ModBatchParams {
                id: self.id.clone(),
                batch: change.batch,
            });
        cx.spawn(async move |this, cx| {
            let answer = undo.await;
            let _ = this.update(cx, |pane, cx| match answer {
                Ok(_) => pane.read_change(cx),
                Err(error) => {
                    pane.undo_failed = Some(t!("Couldn't undo: {why}", why = error).into());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        let Some(change) = self.change.take() else {
            return;
        };
        self.core
            .call_typed::<call::DismissModChange>(ModBatchParams {
                id: self.id.clone(),
                batch: change.batch,
            });
        cx.notify();
    }

    fn present(&mut self, html: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.change_stale = false;
        self.read_change(cx);
        self.watches.clear();
        self.generation += 1;
        let kept = Kept {
            view: self.kept.view.clone(),
            scroll: self.page.is_none().then_some(self.kept.scroll).flatten(),
        };
        let kept = serde_json::to_string(&kept)
            .unwrap_or_else(|_| "{}".to_owned())
            .replace('<', "\\u003c");
        let bridge = format!("({BRIDGE})({kept});");
        let html = sikemux_pages::themed_panel(html, &theme_rule(cx), Some(&bridge));
        if let Some(page) = &self.page {
            page.show(&html);
            return;
        }
        let (events, mut heard) = tokio::sync::mpsc::unbounded_channel();
        self.page = page_view::open(&html, Room::Panel, events, window, cx);
        cx.spawn(async move |this, cx| {
            while let Some(event) = heard.recv().await {
                let heard = this.update(cx, |pane, cx| match event {
                    PageEvent::Link(url) => cx.open_url(&url),
                    PageEvent::Mod(message) => pane.asked(message, cx),
                    PageEvent::Height(_)
                    | PageEvent::Wheel(_)
                    | PageEvent::Pointer(_)
                    | PageEvent::App(_)
                    | PageEvent::Escape => {}
                });
                if heard.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn asked(&mut self, message: Value, cx: &mut Context<Self>) {
        let id = message
            .get("id")
            .and_then(Value::as_u64)
            .unwrap_or_default();
        let name = message
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let params = message.get("params").cloned().unwrap_or_default();
        let most = match name.starts_with("data.") {
            true => MAX_DATA_PARAMS_BYTES,
            false => MAX_PARAMS_BYTES,
        };
        if params.to_string().len() > most {
            return self.answer_to(self.generation, id, Err("those params are too long".into()));
        }
        match message.get("op").and_then(Value::as_str) {
            Some("read") => {
                let (read, generation) = (
                    self.core
                        .request_typed::<call::ModRead>(self.asking(&name, params)),
                    self.generation,
                );
                cx.spawn(async move |this, cx| {
                    let answer = read.await;
                    let _ = this.update(cx, |pane, _| pane.answer_to(generation, id, answer));
                })
                .detach();
            }
            Some("write") => self.write(id, name, params, cx),
            Some("watch") if follows(&name).is_some() => {
                if self.watches.len() >= MAX_WATCHES {
                    return self.watched(id, Err("a mod watches at most 32 things".into()));
                }
                self.watches.insert(
                    id,
                    Watched {
                        name,
                        params,
                        last: None,
                        dirty: true,
                        reading: false,
                    },
                );
                self.gather(cx);
            }
            Some("watch") => {
                let (name, params) = (json!(name), params.to_string());
                self.run(&format!("__sikemux.timed({id},{name},{params})"));
            }
            Some("unwatch") => {
                self.watches.remove(&id);
            }
            Some("view") => {
                let view = message.get("text").and_then(Value::as_str);
                if view.is_none_or(|view| view.len() <= MAX_VIEW_BYTES) {
                    self.kept.view = view.map(str::to_owned);
                }
            }
            Some("scroll") => {
                let at = |axis: &str| {
                    message
                        .get(axis)
                        .and_then(Value::as_f64)
                        .unwrap_or_default()
                };
                self.kept.scroll = Some([at("x"), at("y")]);
            }
            Some("badge") => {
                let badge = message.get("text").and_then(Value::as_str);
                self.core.call_typed::<call::SetModBadge>(BadgeParams {
                    id: self.id.clone(),
                    badge: badge.map(str::to_owned),
                });
            }
            _ => {}
        }
    }

    fn asking(&self, name: &str, params: Value) -> BridgeParams {
        BridgeParams {
            id: self.id.clone(),
            name: name.to_owned(),
            params,
            project: self.project.clone(),
        }
    }

    /// Runs a write, asking the person first when they have not allowed the mod's writes.
    fn write(&mut self, id: u64, name: String, params: Value, cx: &mut Context<Self>) {
        let asked = self.asking(&name, params);
        let (write, generation) = (
            self.core.request_typed::<call::ModWrite>(asked.clone()),
            self.generation,
        );
        cx.spawn(async move |this, cx| {
            let answer = write.await;
            let _ = this.update(cx, |pane, cx| match answer {
                Ok(BridgeWrite::Ask {
                    name,
                    writes,
                    connect,
                }) => {
                    let asking = ModAsk {
                        name,
                        writes,
                        connect,
                    };
                    pane.ask(asking, Some(((generation, id), asked)), cx)
                }
                Ok(BridgeWrite::Done(done)) => pane.answer_to(generation, id, Ok(done)),
                Err(error) => pane.answer_to(generation, id, Err(error)),
            });
        })
        .detach();
    }

    /// Asks the person, once for what the mod declares now, to let the page reach the origins
    /// it names; until they do, its page is closed to the network.
    fn ask_on_open(&mut self, asking: ModAsk, cx: &mut Context<Self>) {
        let declared = (asking.writes.clone(), asking.connect.clone());
        if self.asked.as_ref() != Some(&declared) {
            self.asked = Some(declared);
            self.ask(asking, None, cx);
        }
    }

    /// Asks the person to allow all `asking` declares, then runs the write `pending` waits on.
    fn ask(&self, asking: ModAsk, pending: Option<Pending>, cx: &mut Context<Self>) {
        let (title, body) = asked_of(&asking);
        let pane = cx.weak_entity();
        let _ = self.bench.update(cx, |bench, cx| {
            bench.confirm(
                title,
                body,
                t!("Allow"),
                false,
                move |_, allowed, _, cx| {
                    let (asking, pending) = (asking.clone(), pending.clone());
                    let _ = pane.update(cx, |pane, cx| pane.allowed(allowed, asking, pending, cx));
                },
                cx,
            )
        });
    }

    fn allowed(
        &mut self,
        allowed: bool,
        asking: ModAsk,
        pending: Option<Pending>,
        cx: &mut Context<Self>,
    ) {
        if !allowed {
            if let Some(((generation, id), _)) = pending {
                let refused = Err("the person did not allow this mod's writes".into());
                self.answer_to(generation, id, refused);
            }
            return;
        }
        let allow = self.core.request_typed::<call::AllowMod>(AllowParams {
            id: self.id.clone(),
            writes: Some(asking.writes),
            connect: asking.connect.clone(),
        });
        let reaches = !asking.connect.is_empty();
        let core = self.core.clone();
        cx.spawn(async move |this, cx| {
            let allowed = allow.await;
            if reaches && allowed.is_ok() {
                let _ = this.update(cx, |pane, cx| pane.files_moved(cx));
            }
            let Some(((generation, id), asked)) = pending else {
                return;
            };
            let answer = match allowed {
                Ok(_) => core.request_typed::<call::ModWrite>(asked).await,
                Err(error) => Err(error),
            };
            let _ = this.update(cx, |pane, _| {
                let answer = match answer {
                    Ok(BridgeWrite::Done(done)) => Ok(done),
                    Ok(BridgeWrite::Ask { .. }) => Err("this mod's writes are not allowed".into()),
                    Err(error) => Err(error),
                };
                pane.answer_to(generation, id, answer)
            });
        })
        .detach();
    }

    /// Answers the request `id` of the page shown as `generation`, unless another replaced it.
    fn answer_to(&self, generation: u64, id: u64, answer: Result<Value, String>) {
        if generation == self.generation {
            self.run(&format!("__sikemux.answer({id},{})", outcome(answer)));
        }
    }

    fn watched(&self, id: u64, answer: Result<Value, String>) {
        self.run(&format!("__sikemux.watched({id},{})", outcome(answer)));
    }

    /// Reads the moved watches again once a burst of changes has passed, while the pane shows.
    fn gather(&mut self, cx: &mut Context<Self>) {
        if self.gathering || !self.shown {
            return;
        }
        self.gathering = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(GATHER).await;
            let _ = this.update(cx, |pane, cx| {
                pane.gathering = false;
                pane.read_watches(cx);
            });
        })
        .detach();
    }

    fn read_watches(&mut self, cx: &mut Context<Self>) {
        if !self.shown {
            return;
        }
        let due: Vec<(u64, String, Value)> = self
            .watches
            .iter_mut()
            .filter(|(_, watch)| watch.dirty && !watch.reading)
            .map(|(id, watch)| {
                watch.dirty = false;
                watch.reading = true;
                (*id, watch.name.clone(), watch.params.clone())
            })
            .collect();
        for (id, name, params) in due {
            let read = self
                .core
                .request_typed::<call::ModRead>(self.asking(&name, params));
            let generation = self.generation;
            cx.spawn(async move |this, cx| {
                let answer = read.await;
                let _ = this.update(cx, |pane, cx| {
                    if pane.generation == generation {
                        pane.read_watch(id, answer, cx);
                    }
                });
            })
            .detach();
        }
    }

    fn read_watch(&mut self, id: u64, answer: Result<Value, String>, cx: &mut Context<Self>) {
        let Some(watch) = self.watches.get_mut(&id) else {
            return;
        };
        watch.reading = false;
        let mut hasher = DefaultHasher::new();
        answer.as_ref().map(Value::to_string).hash(&mut hasher);
        let hash = hasher.finish();
        let fresh = watch.last.replace(hash) != Some(hash);
        if watch.dirty {
            self.gather(cx);
        }
        if fresh {
            self.watched(id, answer);
        }
    }
}

/// Says who made the last list of writes to the mod, with Undo and a dismiss, or why undoing it
/// failed.
fn change_bar(
    id: &str,
    change: &ModChange,
    failed: Option<SharedString>,
    undo: impl Fn(&mut App) + 'static,
    dismiss: impl Fn(&mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let (said, tone) = match failed {
        Some(failed) => (failed, t.warn),
        None => {
            let who = change
                .name
                .as_ref()
                .map_or_else(|| t!("an agent").to_owned(), |name| format!("@{name}"));
            let ago = crate::ui::time::ago(change.at);
            let said = match change.documents {
                0 | 1 => t!("Changed by {who} · {ago}", who = who, ago = ago),
                count => t!(
                    "Changed by {who} · {count} documents · {ago}",
                    who = who,
                    count = count,
                    ago = ago
                ),
            };
            (said.into(), t.text_secondary)
        }
    };
    let undo = crate::ui::Button::new(
        SharedString::from(format!("mod-undo-{id}")),
        t!("Undo"),
        crate::ui::Variant::Outline,
    )
    .on_click(move |_, _, cx| undo(cx));
    let dismiss = crate::ui::IconButton::new(
        SharedString::from(format!("mod-dismiss-{id}")),
        Icon::Close,
        t!("Dismiss"),
    )
    .on_click(move |_, _, cx| dismiss(cx));
    crate::ui::notice_bar(
        said,
        tone,
        [undo.into_any_element(), dismiss.into_any_element()],
        cx,
    )
    .into_any_element()
}

/// An answer as the bridge's script takes it: the error, then the value.
fn outcome(answer: Result<Value, String>) -> String {
    match answer {
        Ok(value) => format!("null,{value}"),
        Err(error) => format!("{},null", json!(error)),
    }
}

/// A write the page waits on while the person is asked: which page and request it answers, and
/// the write.
type Pending = ((u64, u64), BridgeParams);

/// The title and words the person is asked to allow `asking` with.
fn asked_of(asking: &ModAsk) -> (String, String) {
    let name = &asking.name;
    let writes: Vec<String> = asking
        .writes
        .iter()
        .map(|write| permission_label(write))
        .collect();
    let (writes, origins) = (writes.join(", "), asking.connect.join(", "));
    match (writes.is_empty(), origins.is_empty()) {
        (false, true) => (
            t!("Allow {name} to make changes?", name = name),
            t!(
                "{name} asks to {writes}. It may do so whenever it is open. You'll be asked again if it wants more. To undo this, right-click {name} in Mods and choose Take back approval.",
                name = name,
                writes = writes
            ),
        ),
        (true, _) => (
            t!("Allow {name} to reach the internet?", name = name),
            t!(
                "{name} asks to reach {origins}, and nowhere else. It may do so whenever it is open. You'll be asked again if it wants more. To undo this, right-click {name} in Mods and choose Take back approval.",
                name = name,
                origins = origins
            ),
        ),
        (false, false) => (
            t!("Allow {name} to make changes and reach the internet?", name = name),
            t!(
                "{name} asks to {writes}, and to reach {origins} and nowhere else. It may do so whenever it is open. You'll be asked again if it wants more. To undo this, right-click {name} in Mods and choose Take back approval.",
                name = name,
                writes = writes,
                origins = origins
            ),
        ),
    }
}

/// Plain-English wording for a mod read or write permission id.
pub(crate) fn permission_label(name: &str) -> String {
    match name {
        "agents" => t!("Agents and their status").into(),
        "tasks" => t!("Work items").into(),
        "processes" => t!("Running processes").into(),
        "runs" => t!("Process runs").into(),
        "questions" => t!("Open questions").into(),
        "inbox" => t!("Inbox items").into(),
        "usage" => t!("Usage and limits").into(),
        "load" => t!("Host load").into(),
        "repo" => t!("Repository info").into(),
        "git" => t!("Git status and changes").into(),
        "agents.send" => t!("message agents").into(),
        "tasks.add" => t!("add work for agents to pick up").into(),
        "tasks.update" => t!("change the work agents pick up").into(),
        other => other.to_owned(),
    }
}

fn theme_rule(cx: &Context<ModPane>) -> String {
    let t = Tokens::get(cx);
    theme::page_rule(t, cfg!(target_os = "linux").then(|| theme::page_ground(t)))
}

impl Render for ModPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.shown {
            self.read_page(window, cx);
        }
        let drawn: AnyElement = match (&self.page, &self.problem) {
            (_, Some(problem)) => div()
                .track_focus(&self.focus)
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .px_6()
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(Tokens::get(cx).text_tertiary)
                .child(problem.clone())
                .into_any_element(),
            (Some(page), None) => gpui_native_view::native_view(
                SharedString::from(format!("mod-{}", self.id)),
                &page.surface,
            )
            .track_focus(&self.focus)
            .size_full()
            .into_any_element(),
            (None, None) => div()
                .track_focus(&self.focus)
                .size_full()
                .into_any_element(),
        };
        div()
            .key_context("ModPane")
            .size_full()
            .flex()
            .flex_col()
            .children(self.change.as_ref().map(|change| {
                let (undo, dismiss) = (cx.weak_entity(), cx.weak_entity());
                change_bar(
                    &self.id,
                    change,
                    self.undo_failed.clone(),
                    move |cx| {
                        let _ = undo.update(cx, |pane, cx| pane.undo(cx));
                    },
                    move |cx| {
                        let _ = dismiss.update(cx, |pane, cx| pane.dismiss(cx));
                    },
                    cx,
                )
            }))
            .child(div().flex_1().min_h_0().child(drawn))
    }
}

impl Workbench {
    /// Keeps a page for each mod on a desk of the host in front, showing those the desks in sight
    /// show and pausing the rest, and lets go of those no desk holds.
    pub(crate) fn mod_panes(&mut self, cx: &mut Context<Self>) {
        let open: BTreeSet<String> = (self.shown().into_iter())
            .flat_map(|view| view.layout.mods.values().flatten().cloned())
            .collect();
        let core = self.target();
        self.mod_panes
            .retain(|id, pane| open.contains(id) && pane.read(cx).core.place() == core.place());
        let showing = self.mods_in_sight(cx);
        let mut hid = false;
        for id in open {
            let bench = cx.weak_entity();
            let pane = (self.mod_panes.entry(id.clone()))
                .or_insert_with(|| cx.new(|cx| ModPane::new(id.clone(), core.clone(), bench, cx)))
                .clone();
            let desks: Vec<&String> = (showing.iter())
                .filter(|(_, shown)| *shown == id)
                .map(|(agent, _)| agent)
                .collect();
            let kept = (pane.read(cx).desk.as_ref()).filter(|desk| desks.contains(desk));
            match kept.or(desks.first().copied()).cloned() {
                Some(agent) => {
                    let project = self.project_folder_of(&agent);
                    pane.update(cx, |pane, cx| pane.show_on(&agent, project, cx));
                }
                None => hid |= pane.update(cx, |pane, cx| pane.hide(cx)),
            }
        }
        if hid {
            self.drop_mod_pages(cx);
        }
    }

    /// The agents whose desks are in the tab in front and show a mod, each with the mod's id, the
    /// agent in front first.
    fn mods_in_sight(&self, cx: &Context<Self>) -> Vec<(String, String)> {
        let Some(tab) = self.tab() else {
            return Vec::new();
        };
        let front = self.front_agent().map(|(.., agent)| agent);
        let desks = self.desks.read(cx);
        let mut showing: Vec<(String, String)> = crate::panes::views(&tab.pane)
            .filter(|view| view.kind == PaneKind::Desk)
            .filter_map(|view| {
                let shown = desks.mod_shown(view.target)?;
                Some((view.target.clone(), shown.to_owned()))
            })
            .collect();
        sikemux_base::sort::by_key(&mut showing, |(agent, _)| Some(agent) != front.as_ref());
        showing
    }

    /// The mod the desk of the agent in front shows, while that desk is in sight.
    pub(crate) fn front_mod(&self, cx: &Context<Self>) -> Option<String> {
        self.mods_in_sight(cx).into_iter().next().map(|(_, id)| id)
    }

    fn project_folder_of(&self, agent: &str) -> Option<String> {
        let project = self.agent_by_id(agent)?.project;
        let known = self.projects().iter().find(|known| known.id == project)?;
        Some(known.path.to_string_lossy().into_owned())
    }

    /// Lets go of the pages of mod panes out of sight, but for the latest few put there, once they
    /// have been out of sight a while.
    pub(crate) fn drop_mod_pages(&mut self, cx: &mut Context<Self>) {
        let mut hidden: Vec<(Instant, &gpui_kit::Entity<ModPane>)> = (self.mod_panes.values())
            .filter_map(|pane| Some((pane.read(cx).live_hidden_since()?, pane)))
            .collect();
        sikemux_base::sort::by_key(&mut hidden, |(since, _)| std::cmp::Reverse(*since));
        for (since, pane) in hidden.into_iter().skip(LIVE_HIDDEN) {
            if since.elapsed() >= DROP_AFTER {
                pane.update(cx, |pane, _| pane.drop_page());
            }
        }
    }

    /// The core at `place` said the files of the mods in `paths` moved, or of any mod without.
    pub(crate) fn mods_moved(
        &mut self,
        place: &Place,
        paths: Option<&[String]>,
        cx: &mut Context<Self>,
    ) {
        for pane in self.mod_panes.values() {
            let moved = {
                let pane = pane.read(cx);
                pane.core.place() == place && paths.is_none_or(|paths| paths.contains(&pane.id))
            };
            if moved {
                pane.update(cx, |pane, cx| pane.files_moved(cx));
            }
        }
    }

    /// The data of the mods on `place` moved, in the collections `paths` names as
    /// `mod/collection`, or in any without.
    pub(crate) fn mods_data_moved(
        &mut self,
        place: &Place,
        paths: Option<&[String]>,
        cx: &mut Context<Self>,
    ) {
        for pane in self.mod_panes.values() {
            let collections: Option<Vec<&str>> = {
                let pane = pane.read(cx);
                if pane.core.place() != place {
                    continue;
                }
                paths.map(|paths| {
                    paths
                        .iter()
                        .filter_map(|path| path.split_once('/'))
                        .filter(|(id, _)| *id == pane.id)
                        .map(|(_, collection)| collection)
                        .collect()
                })
            };
            if collections.as_ref().is_some_and(Vec::is_empty) {
                continue;
            }
            pane.update(cx, |pane, cx| pane.data_moved(collections.as_deref(), cx));
        }
    }

    /// Something the mods on `place` may watch moved.
    pub(crate) fn mods_follow(
        &mut self,
        place: &Place,
        moved: crate::mod_pane::Moved,
        cx: &mut Context<Self>,
    ) {
        for pane in self.mod_panes.values() {
            if pane.read(cx).core.place() == place {
                pane.update(cx, |pane, cx| pane.moved(moved, cx));
            }
        }
    }
}
