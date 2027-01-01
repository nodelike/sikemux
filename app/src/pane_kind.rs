//! What the app does with each kind of view, in one place: what it is called and drawn with,
//! where the rail opens it, its page on the tab rail, whether its menu moves it out of a split
//! into a tab of its own, how it is made and drawn, and how it takes the keys.

use crate::workbench::actions;
use crate::workbench::actions::CommandId;
use gpui_kit::{
    div, AnyElement, App, Context, Focusable, Hsla, IntoElement, ParentElement, Styled, Window,
};
use sikemux_view::layout::PaneKind;
use sikemux_view::prefs::TabRailPage;
use sikemux_wire::protocol::SessionId;

use crate::icons::Icon;
use crate::theme::{Tokens, TEXT_XS};
use crate::ui;
use crate::workbench::Workbench;

pub struct Kind {
    pub icon: Icon,
    /// What a tab of it is called when nothing in it names it.
    pub label: &'static str,
    pub separable: Separable,
    /// Whether a swipe over its tab pages between tabs; one that scrolls sideways itself keeps
    /// the gesture.
    pub swipe_pages: bool,
}

/// Whether a split's view of the kind can move out into a tab of its own.
#[derive(Clone, Copy, PartialEq)]
pub enum Separable {
    Always,
    /// Once what it shows is saved, so nothing unsaved is torn away.
    WhenSaved,
    Never,
}

pub fn of(kind: PaneKind) -> Kind {
    let kind_of = |icon, label, separable, swipe_pages| Kind {
        icon,
        label,
        separable,
        swipe_pages,
    };
    use Separable::{Always, Never, WhenSaved};
    match kind {
        PaneKind::Agent => kind_of(Icon::Agent, t!("Agent"), Never, true),
        PaneKind::Terminal => kind_of(Icon::Terminal, t!("Terminal"), Always, true),
        PaneKind::Files => kind_of(Icon::File, t!("Files"), WhenSaved, false),
        PaneKind::Git => kind_of(Icon::Git, t!("Changes"), Always, true),
        PaneKind::Desk => kind_of(Icon::PanelRight, t!("Desk"), Never, false),
        PaneKind::ProjectSettings => kind_of(Icon::Book, t!("Playbook"), Never, true),
        PaneKind::InstallSikemux => kind_of(Icon::Server, "Sikemux", Never, true),
        PaneKind::Stash => kind_of(Icon::Stash, t!("Saved for later"), Never, true),
        PaneKind::Unknown => kind_of(Icon::Window, t!("Needs a newer Sikemux"), Never, true),
    }
}

/// A surface of each project on the side rail, in the order it lists them.
pub struct Surface {
    pub id: &'static str,
    pub kind: PaneKind,
    pub label: &'static str,
    pub command: CommandId,
}

pub const SURFACES: [Surface; 3] = [
    Surface {
        id: "surface-files",
        kind: PaneKind::Files,
        label: n!("Files"),
        command: actions::FocusFiles::ID,
    },
    Surface {
        id: "surface-agents",
        kind: PaneKind::Agent,
        label: n!("Agents"),
        command: actions::FocusAgents::ID,
    },
    Surface {
        id: "surface-changes",
        kind: PaneKind::Git,
        label: n!("Changes"),
        command: actions::FocusGit::ID,
    },
];

/// The tab rail's pages in the order they sit, left to right.
pub const PAGES: [TabRailPage; 4] = [
    TabRailPage::Agents,
    TabRailPage::Terminals,
    TabRailPage::Files,
    TabRailPage::Pages,
];

/// The kind whose views a tab rail page lists; none for the artifacts, which open on the desk.
pub fn listed_on(page: TabRailPage) -> Option<PaneKind> {
    Some(match page {
        TabRailPage::Agents => PaneKind::Agent,
        TabRailPage::Terminals => PaneKind::Terminal,
        TabRailPage::Files => PaneKind::Files,
        TabRailPage::Pages | TabRailPage::Mods => return None,
    })
}

/// The tab rail's page that lists views of `kind`.
pub fn page_of(kind: PaneKind) -> Option<TabRailPage> {
    PAGES
        .into_iter()
        .find(|page| listed_on(*page) == Some(kind))
}

/// The colour of its icon on a tab: a terminal's is lit, as it runs something.
pub fn tint(kind: PaneKind, t: &Tokens) -> Hsla {
    match kind {
        PaneKind::Terminal => t.live,
        _ => t.text_tertiary,
    }
}

/// Makes what a view of `kind` needs, as its tab comes to the front. A mod's and a desk's panes
/// are made for the whole strip by [`Workbench::settle_front`], which lets go of those it no
/// longer shows; the rest make themselves as they draw or hold nothing to make.
pub fn make(
    kind: PaneKind,
    bench: &mut Workbench,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    match kind {
        PaneKind::Git => bench.git_pane(window, cx),
        PaneKind::Agent
        | PaneKind::Terminal
        | PaneKind::Files
        | PaneKind::Desk
        | PaneKind::ProjectSettings
        | PaneKind::InstallSikemux
        | PaneKind::Stash
        | PaneKind::Unknown => {}
    }
}

/// Draws the view `id` of `drawn`, a `kind` showing `target`.
pub fn draw(
    kind: PaneKind,
    bench: &Workbench,
    drawn: crate::panes::DrawnTab<'_>,
    id: &str,
    target: &str,
    window: &Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    match kind {
        PaneKind::Terminal => ui::pane(cx)
            .child(crate::terminal::pane(
                bench,
                &cx.entity(),
                drawn.place,
                target,
                cx,
            ))
            .into_any_element(),
        PaneKind::Files => ui::pane(cx)
            .child(crate::editor::pane(
                bench,
                &cx.entity(),
                drawn.place,
                target,
                drawn.in_front,
                window,
                cx,
            ))
            .into_any_element(),
        PaneKind::Git => crate::git::pane(bench, drawn.place, target, drawn.in_front, window, cx),
        PaneKind::Agent => crate::home::agent_view(bench, drawn, id, target, cx),
        PaneKind::Desk => crate::desk::pane(bench, drawn, target, window, cx),
        PaneKind::ProjectSettings => crate::playbook::pane(bench, target, window, cx),
        PaneKind::InstallSikemux => crate::hosts::install_pane::pane(bench, target, cx),
        PaneKind::Stash => only_words(t!("What you saved is in Work, under Saved for later."), cx),
        PaneKind::Unknown => only_words(t!("This tab needs a newer Sikemux."), cx),
    }
}

/// A tab with nothing of its own to draw, which says why.
fn only_words(words: &'static str, cx: &App) -> AnyElement {
    ui::pane(cx)
        .child(
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(crate::theme::ui_text(TEXT_XS))
                .text_color(Tokens::get(cx).text_tertiary)
                .child(words),
        )
        .into_any_element()
}

/// Puts the keys in a view of `kind` showing `target`, or else in the window.
pub fn focus(kind: PaneKind, bench: &Workbench, target: &str, window: &mut Window, cx: &mut App) {
    match kind {
        PaneKind::Terminal => {
            let focus = target.parse::<SessionId>().ok().and_then(|session| {
                let key = bench.terminals.key(&bench.place(), session);
                bench.terminals.focus(key)
            });
            if let Some(focus) = focus {
                window.focus(focus, cx);
                crate::keyboard::reclaim_native_keyboard(window);
            }
        }
        PaneKind::Agent if bench.work_beside(target, cx) => {
            if let Some(work) = crate::desk::work_focus(bench, target, cx) {
                work.focus(window, cx);
                crate::keyboard::reclaim_native_keyboard(window);
            }
        }
        PaneKind::Agent => {
            if let Some(composing) =
                (bench.chats.open.get(target)).and_then(|chat| chat.composer.as_ref())
            {
                composing.draft.read(cx).focus_handle(cx).focus(window, cx);
                crate::keyboard::reclaim_native_keyboard(window);
            }
        }
        PaneKind::Desk => match crate::desk::page_focus(bench, target, cx) {
            Some(page) => page.focus(window, cx),
            None => {
                bench.keys.focus.focus(window, cx);
                crate::keyboard::reclaim_native_keyboard(window);
            }
        },
        PaneKind::Files
        | PaneKind::Git
        | PaneKind::ProjectSettings
        | PaneKind::InstallSikemux
        | PaneKind::Stash
        | PaneKind::Unknown => {
            bench.keys.focus.focus(window, cx);
            crate::keyboard::reclaim_native_keyboard(window);
        }
    }
}
