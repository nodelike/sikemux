//! ⌘F on a desk's page: a find bar over the page's top right corner, which marks every
//! place it finds on the page and steps between them.

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{
    actions, AnyElement, App, AppContext, Context, Entity, Focusable, IntoElement, KeyBinding,
    Subscription, Window,
};
use sikemux_browser::find::{Found, Query, Step};

use super::engine::runtime;
use crate::ui::find_bar::{FindNext, FindPrevious};
use crate::ui::FindBar;
use crate::workbench::Workbench;

actions!(browser_find, [FindInPage]);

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
    agent: String,
    input: Entity<InputState>,
    match_case: bool,
    whole_word: bool,
    found: Option<Found>,
    /// Which search the bar last asked for, so an answer to an older one is let go.
    asked: u64,
    _typed: Subscription,
}

impl Workbench {
    /// Opens the find bar over `agent`'s page, or puts the person back in it.
    pub(super) fn open_page_find(
        &mut self,
        agent: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let open = (self.desks.read(cx).finding.as_ref())
            .filter(|finding| finding.agent == agent)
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
        let desks = self.desks.read(cx);
        let (Some(engine), Some(finding), Some(page)) = (
            desks.engine.clone(),
            (desks.finding.as_ref()).filter(|finding| finding.agent == agent),
            desks.displayed_page(agent),
        ) else {
            return;
        };
        let (owner, tab) = (page.owner(agent).to_owned(), page.tab().id.clone());
        let (text, match_case, whole_word) = (
            finding.input.read(cx).value().to_string(),
            finding.match_case,
            finding.whole_word,
        );
        let asked = self.desks.update(cx, |desks, _| {
            let finding = desks.finding.as_mut()?;
            finding.asked += 1;
            Some(finding.asked)
        });
        let found = runtime().spawn(async move {
            let query = Query {
                text: &text,
                match_case,
                whole_word,
            };
            engine.find_in_tab(&owner, &tab, &query, step).await.ok()
        });
        cx.spawn(async move |bench, cx| {
            let found = found.await.ok().flatten();
            let _ = bench.update(cx, |bench, cx| {
                bench.desks.update(cx, |desks, cx| {
                    let finding =
                        (desks.finding.as_mut()).filter(|finding| Some(finding.asked) == asked);
                    if let Some(finding) = finding {
                        finding.found = found;
                        cx.notify();
                    }
                })
            });
        })
        .detach();
    }

    fn flip_page_find(&mut self, agent: &str, flip: fn(&mut PageFind), cx: &mut Context<Self>) {
        self.desks.update(cx, |desks, _| {
            if let Some(finding) = desks.finding.as_mut() {
                flip(finding);
            }
        });
        self.find_on_page(agent, Step::Again, cx);
    }

    /// Closes the find bar, wherever it is, and takes its marks off the page.
    fn end_page_find(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let finding = self.desks.update(cx, |desks, cx| {
            cx.notify();
            desks.finding.take()
        })?;
        let desks = self.desks.read(cx);
        let page = desks.displayed_page(&finding.agent);
        if let (Some(engine), Some(page)) = (desks.engine.clone(), page) {
            let (owner, tab) = (page.owner(&finding.agent).to_owned(), page.tab().id.clone());
            runtime().spawn(async move {
                let _ = engine.end_find(&owner, &tab).await;
            });
        }
        Some(finding.agent)
    }

    /// Closes the find bar and gives the keys back to its page.
    fn close_page_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(agent) = self.end_page_find(cx) else {
            return;
        };
        if let Some(page) = self.desks.read(cx).pages.get(&agent) {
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
    let finding =
        (bench.desks.read(cx).finding.as_ref()).filter(|finding| finding.agent == agent)?;
    let label = match finding.found {
        Some(Found { at, count }) if count > 0 => format!("{}/{count}", at + 1),
        _ if finding.input.read(cx).value().is_empty() => "0/0".to_owned(),
        _ => t!("No results").to_owned(),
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
