//! ⌘F on a desk's page: a find bar over the page's top right corner, which marks every
//! place it finds on the page and steps between them.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{
    actions, AnyElement, App, AppContext, Context, Entity, Focusable, IntoElement, KeyBinding,
    Subscription, Window,
};
use sikemux_browser::find::{Found, Query, Step};
use sikemux_browser::BrowserManager;

use super::engine::runtime;
use super::{DeskKind, Desks};
use crate::ui::find_bar::{FindNext, FindPrevious};
use crate::ui::FindBar;
use crate::workbench::Workbench;

actions!(browser_find, [FindInPage]);

static ASKED: AtomicU64 = AtomicU64::new(1);

pub fn install(cx: &mut App) {
    let (find, next, previous) = if cfg!(target_os = "macos") {
        ("cmd-f", "cmd-g", "cmd-shift-g")
    } else {
        ("ctrl-f", "ctrl-g", "ctrl-shift-g")
    };
    let page = Some("BrowserPage");
    cx.bind_keys([
        KeyBinding::new(find, FindInPage, page),
        KeyBinding::new(next, FindNext, page),
        KeyBinding::new(previous, FindPrevious, page),
    ]);
}

/// The find bar over one desk's page, while it is open.
pub(crate) struct PageFind {
    pub(super) agent: String,
    pub(super) input: Entity<InputState>,
    owner: String,
    tab: String,
    url: String,
    was_loading: bool,
    match_case: bool,
    whole_word: bool,
    found: Option<Found>,
    /// Which search the bar last asked for, so an answer to an older one is let go.
    asked: u64,
    _typed: Subscription,
}

impl PageFind {
    pub(super) fn clear_marks(self, engine: Option<Arc<BrowserManager>>) {
        let Some(engine) = engine else {
            return;
        };
        let token = ASKED.fetch_add(1, Ordering::Relaxed);
        let (owner, tab) = (self.owner, self.tab);
        runtime().spawn(async move {
            let _ = engine.end_find(&owner, &tab, token).await;
        });
    }
}

fn url_without_fragment(url: &str) -> &str {
    url.split('#').next().unwrap_or(url)
}

fn live_target(desks: &Desks, agent: &str) -> Option<(String, String, String, bool)> {
    if desks.kind_of(agent) != DeskKind::Pages || desks.opening_artifacts.contains_key(agent) {
        return None;
    }
    let page = desks.displayed_page(agent)?;
    let tab = page.tab();
    if desks.projected_to(&tab.id).is_some() {
        return None;
    }
    Some((
        page.owner(agent).to_owned(),
        tab.id.clone(),
        url_without_fragment(&tab.url).to_owned(),
        tab.loading,
    ))
}

impl Workbench {
    /// Opens the find bar over `agent`'s page, or puts the person back in it.
    pub(super) fn open_page_find(
        &mut self,
        agent: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((owner, tab, url, loading)) = live_target(self.desks.read(cx), agent) else {
            return;
        };
        let open = (self.desks.read(cx).finding.as_ref())
            .filter(|finding| {
                finding.agent == agent && finding.owner == owner && finding.tab == tab
            })
            .map(|finding| finding.input.clone());
        let input = open.unwrap_or_else(|| {
            self.end_page_find(cx);
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Find in page")));
            let typed = {
                let agent = agent.to_owned();
                cx.subscribe(&input, move |bench, _, event: &InputEvent, cx| {
                    if let InputEvent::Change = event {
                        bench.find_on_page(&agent, Step::Again, cx);
                    }
                })
            };
            let finding = PageFind {
                agent: agent.to_owned(),
                input: input.clone(),
                owner,
                tab,
                url,
                was_loading: loading,
                match_case: false,
                whole_word: false,
                found: None,
                asked: 0,
                _typed: typed,
            };
            self.desks.update(cx, |desks, cx| {
                desks.finding = Some(finding);
                cx.notify();
            });
            input
        });
        input.update(cx, |input, cx| input.select_all(window, cx));
        input.read(cx).focus_handle(cx).focus(window, cx);
    }

    /// Looks for what the bar over `agent`'s page holds, moving to the place `step` says.
    pub(super) fn find_on_page(&mut self, agent: &str, step: Step, cx: &mut Context<Self>) {
        let (engine, owner, tab, text, match_case, whole_word) = {
            let desks = self.desks.read(cx);
            let (Some(engine), Some(finding)) = (
                desks.engine.clone(),
                (desks.finding.as_ref()).filter(|finding| finding.agent == agent),
            ) else {
                return;
            };
            if live_target(desks, agent)
                .is_none_or(|(owner, tab, _, _)| owner != finding.owner || tab != finding.tab)
            {
                return;
            }
            (
                engine,
                finding.owner.clone(),
                finding.tab.clone(),
                finding.input.read(cx).value().to_string(),
                finding.match_case,
                finding.whole_word,
            )
        };
        let asked = ASKED.fetch_add(1, Ordering::Relaxed);
        self.desks.update(cx, |desks, cx| {
            if let Some(finding) = desks.finding.as_mut().filter(|f| f.agent == agent) {
                finding.asked = asked;
                if text.is_empty() {
                    finding.found = None;
                }
                cx.notify();
            }
        });
        let found = runtime().spawn(async move {
            let query = Query {
                text: &text,
                match_case,
                whole_word,
            };
            engine.find_in_tab(&owner, &tab, &query, step, asked).await
        });
        let agent = agent.to_owned();
        cx.spawn(async move |bench, cx| {
            let result = found.await.ok();
            let _ = bench.update(cx, |bench, cx| {
                bench.desks.update(cx, |desks, cx| {
                    let Some(finding) = (desks.finding.as_mut())
                        .filter(|finding| finding.agent == agent && finding.asked == asked)
                    else {
                        return;
                    };
                    match result {
                        Some(Ok(Some(found))) => {
                            finding.found = Some(found);
                            cx.notify();
                        }
                        Some(Ok(None)) => {}
                        Some(Err(_)) | None => {
                            finding.found = Some(Found::default());
                            cx.notify();
                        }
                    }
                })
            });
        })
        .detach();
    }

    /// Closes the find bar when its tab switches, navigates, or goes away, and re-runs it
    /// after a same-URL reload finishes.
    pub(super) fn sync_page_find(&mut self, cx: &mut Context<Self>) {
        enum Action {
            Keep,
            Close,
            Reloaded(String),
        }
        let action = self.desks.update(cx, |desks, cx| {
            let Some(finding) = desks.finding.as_ref() else {
                return Action::Keep;
            };
            let agent = finding.agent.clone();
            let Some((owner, tab, url, loading)) = live_target(desks, &agent) else {
                return Action::Close;
            };
            if owner != finding.owner || tab != finding.tab || url != finding.url {
                return Action::Close;
            }
            let Some(finding) = desks.finding.as_mut() else {
                return Action::Keep;
            };
            let was_loading = std::mem::replace(&mut finding.was_loading, loading);
            if loading && !was_loading {
                finding.found = None;
                cx.notify();
            } else if !loading && was_loading && !finding.input.read(cx).value().is_empty() {
                return Action::Reloaded(agent);
            }
            Action::Keep
        });
        match action {
            Action::Keep => {}
            Action::Close => {
                self.end_page_find(cx);
            }
            Action::Reloaded(agent) => self.find_on_page(&agent, Step::Again, cx),
        }
    }

    fn flip_page_find(&mut self, agent: &str, flip: fn(&mut PageFind), cx: &mut Context<Self>) {
        self.desks.update(cx, |desks, _| {
            if let Some(finding) = desks.finding.as_mut().filter(|f| f.agent == agent) {
                flip(finding);
            }
        });
        self.find_on_page(agent, Step::Again, cx);
    }

    /// Closes the find bar, wherever it is, and takes its marks off the page.
    fn end_page_find(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let (finding, engine) = self.desks.update(cx, |desks, cx| {
            let finding = desks.finding.take()?;
            cx.notify();
            Some((finding, desks.engine.clone()))
        })?;
        let agent = finding.agent.clone();
        finding.clear_marks(engine);
        Some(agent)
    }

    /// Closes the find bar and gives the keys back to its page.
    fn close_page_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(agent) = self.end_page_find(cx) else {
            return;
        };
        if let Some(page) = self.desks.read(cx).page(self.window_id, &agent) {
            page.focus.clone().focus(window, cx);
        }
    }
}

/// The find bar over `agent`'s page, while it is open.
pub(super) fn bar(
    bench: &Workbench,
    agent: &str,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let desks = bench.desks.read(cx);
    let finding = (desks.finding.as_ref()).filter(|finding| finding.agent == agent)?;
    let label = match finding.found {
        _ if finding.input.read(cx).value().is_empty() => "0/0".to_owned(),
        Some(Found { at, count }) if count > 0 => format!("{}/{count}", at + 1),
        Some(_) => t!("No results").to_owned(),
        None => String::new(),
    };
    let (input, match_case, whole_word) = (
        finding.input.clone(),
        finding.match_case,
        finding.whole_word,
    );
    let this = cx.entity();
    let on = |act: fn(&mut Workbench, &str, &mut Window, &mut Context<Workbench>)| {
        let (this, agent) = (this.clone(), agent.to_owned());
        move |window: &mut Window, cx: &mut App| {
            this.update(cx, |bench, cx| act(bench, &agent, window, cx))
        }
    };
    let step = {
        let (this, agent) = (this.clone(), agent.to_owned());
        move |forward: bool, _: &mut Window, cx: &mut App| {
            let step = if forward { Step::Next } else { Step::Previous };
            this.update(cx, |bench, cx| bench.find_on_page(&agent, step, cx))
        }
    };
    Some(
        FindBar::new(&input, label)
            .match_case(
                match_case,
                on(|bench, agent, _, cx| {
                    bench.flip_page_find(agent, |finding| finding.match_case ^= true, cx)
                }),
            )
            .whole_word(
                whole_word,
                on(|bench, agent, _, cx| {
                    bench.flip_page_find(agent, |finding| finding.whole_word ^= true, cx)
                }),
            )
            .on_step(step)
            .on_close(on(|bench, _, window, cx| bench.close_page_find(window, cx)))
            .into_any_element(),
    )
}
