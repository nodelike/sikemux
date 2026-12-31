//! The project's Library: its artifacts as a gallery of cards, narrowed by scope, type and
//! words, and one artifact read at full size with the shared composer floating under it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    actions, canvas, div, img, px, uniform_list, Anchor, AnyElement, App, AppContext, Context,
    Entity, FocusHandle, FontWeight, InteractiveElement, IntoElement, KeyBinding, ObjectFit,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, StyledImage,
    Subscription, WeakEntity, Window,
};
use sikemux_calls::call;
use sikemux_calls::harness::{ListedPage, PageParams, ReceivedKind};

use super::folder_of;
use crate::icons::Icon;
use crate::send_to::SendSubject;
use crate::stage_screen::Screen;
use crate::theme::{self, Tokens, TEXT_2XS, TEXT_2XS_H, TEXT_SM, TEXT_XS, TEXT_XS_H};
use crate::ui::{self, Clicks};
use crate::workbench::Workbench;

actions!(library, [Leave]);

const CONTEXT: &str = "Library";
const CARD_MIN: f32 = 236.;
const GAP: f32 = 16.;
const SEARCH_MIN: f32 = 64.;
const SIDE: f32 = 22.;
const BAR: f32 = 52.;
/// Narrower than these, the bar names only the chosen tab, then drops the type menu's name, the
/// count and its title in turn. The chosen tab always keeps its name.
const TAB_NAMES: f32 = 760.;
const TYPE_NAME: f32 = 660.;
const COUNT: f32 = 580.;
const TITLE: f32 = 540.;
/// Narrower than this, the search and the type menu take a row of their own under the tabs.
const ONE_ROW: f32 = 480.;

pub fn install(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Leave, Some(CONTEXT))]);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Scope {
    #[default]
    All,
    Starred,
    Shared,
    FromTeammates,
}

impl Scope {
    fn holds(self, page: &ListedPage) -> bool {
        match self {
            Scope::All => true,
            Scope::Starred => page.pinned,
            Scope::Shared => page.shared.is_some(),
            Scope::FromTeammates => page.from_teammate.is_some(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Kind {
    Docs,
    Visuals,
    Interactive,
    Slides,
    Chats,
}

impl Kind {
    const ALL: [Kind; 5] = [
        Kind::Docs,
        Kind::Visuals,
        Kind::Interactive,
        Kind::Slides,
        Kind::Chats,
    ];

    pub(super) fn of(page: &ListedPage) -> Self {
        match page.from_teammate.as_ref().map(|sender| sender.kind) {
            Some(ReceivedKind::Chat) => return Kind::Chats,
            Some(ReceivedKind::Screenshot) => return Kind::Visuals,
            Some(ReceivedKind::Artifact) | None => {}
        }
        match page.kind.as_str() {
            "markdown" | "document" | "pdf" => Kind::Docs,
            "image" | "screenshot" | "video" | "recording" => Kind::Visuals,
            "deck" => Kind::Slides,
            _ => Kind::Interactive,
        }
    }

    pub(super) fn icon(self) -> Icon {
        match self {
            Kind::Docs => Icon::FileText,
            Kind::Visuals => Icon::Image,
            Kind::Interactive => Icon::Globe,
            Kind::Slides => Icon::Presentation,
            Kind::Chats => Icon::Message,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Kind::Docs => t!("Docs"),
            Kind::Visuals => t!("Visuals"),
            Kind::Interactive => t!("Interactive"),
            Kind::Slides => t!("Slides"),
            Kind::Chats => t!("Chats"),
        }
    }

    fn one(self) -> &'static str {
        match self {
            Kind::Docs => t!("Doc"),
            Kind::Visuals => t!("Visual"),
            Kind::Interactive => t!("Interactive"),
            Kind::Slides => t!("Slides"),
            Kind::Chats => t!("Chat"),
        }
    }
}

/// What this window keeps of the Library while it is open: how it is narrowed, the artifact
/// being read and its view, and the gallery's measured width.
pub(crate) struct Library {
    pub(crate) focus: FocusHandle,
    reader_focus: FocusHandle,
    scope: Scope,
    kind: Option<Kind>,
    search: Entity<InputState>,
    reading: Option<String>,
    reading_gen: u64,
    reading_stamp: Option<super::PageStamp>,
    pending_reload: bool,
    view: Option<crate::page_view::View>,
    failed: Option<String>,
    foot: Option<Entity<ReaderFoot>>,
    foot_height: Rc<Cell<f32>>,
    width: Rc<Cell<f32>>,
    pub(super) cards: RefCell<super::cards::Cards>,
    _typing: Subscription,
}

impl Library {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Workbench>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Search library")));
        let typing = cx.subscribe(&search, |bench, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                bench.parts.redraw_stage(cx);
            }
        });
        Self {
            focus: cx.focus_handle(),
            reader_focus: cx.focus_handle(),
            scope: Scope::All,
            kind: None,
            search,
            reading: None,
            reading_gen: 0,
            reading_stamp: None,
            pending_reload: false,
            view: None,
            failed: None,
            foot: None,
            foot_height: Rc::new(Cell::new(0.)),
            width: Rc::new(Cell::new(0.)),
            cards: RefCell::default(),
            _typing: typing,
        }
    }

    pub(super) fn is_reading(&self) -> bool {
        self.reading.is_some()
    }

    pub(super) fn reading_id(&self) -> Option<&str> {
        self.reading.as_deref()
    }

    /// Lets go of the artifact being read, and its view.
    pub(crate) fn put_down(&mut self) {
        self.reading_gen = self.reading_gen.wrapping_add(1);
        self.reading = None;
        self.reading_stamp = None;
        self.pending_reload = false;
        self.view = None;
        self.failed = None;
        self.cards.borrow_mut().drawing();
    }

    fn words(&self, cx: &App) -> Vec<String> {
        let value = self.search.read(cx).value().to_lowercase();
        value.split_whitespace().map(str::to_owned).collect()
    }
}

impl Workbench {
    /// Opens the project's Library in the stage's place.
    pub(crate) fn show_library(&mut self, cx: &mut Context<Self>) {
        self.library.cards.borrow_mut().retry_missing();
        self.library.put_down();
        self.show_screen(Screen::Library, cx);
    }

    /// The artifacts the Library shows now, newest first with starred ones ahead; none until
    /// the project's list has come.
    fn library_pages(&self, cx: &App) -> Option<Vec<&ListedPage>> {
        let project = self.project()?;
        let listed = self.pages.listed_in(&self.place(), &folder_of(project))?;
        let (scope, kind, words) = (
            self.library.scope,
            self.library.kind,
            self.library.words(cx),
        );
        let found = listed.iter().filter(|page| {
            scope.holds(page) && kind.is_none_or(|kind| Kind::of(page) == kind) && {
                words.is_empty() || {
                    let text = format!("{} {}", page.title, page.id).to_lowercase();
                    words.iter().all(|word| text.contains(word.as_str()))
                }
            }
        });
        Some(found.collect())
    }

    pub(crate) fn read_in_library(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.library.reading_gen = self.library.reading_gen.wrapping_add(1);
        let gen = self.library.reading_gen;
        self.library.reading = Some(id.to_owned());
        self.library.reading_stamp = None;
        self.library.pending_reload = false;
        self.library.failed = None;
        if self.library.foot.is_none() {
            let (bench, height) = (cx.weak_entity(), self.library.foot_height.clone());
            self.library.foot = Some(cx.new(|_| ReaderFoot { bench, height }));
        }
        if let Some(foot) = &self.library.foot {
            foot.update(cx, |_, cx| cx.notify());
        }
        let params = PageParams::new(id).without_picture().standalone();
        let target = self.target();
        let place = target.place().clone();
        let asked = target.request_typed::<call::ReadPage>(params);
        let id = id.to_owned();
        cx.spawn_in(window, async move |bench, cx| {
            let read = asked.await;
            let _ = bench.update_in(cx, |bench, window, cx| {
                if bench.library.reading_gen != gen
                    || bench.library.reading.as_deref() != Some(id.as_str())
                    || bench.place() != place
                {
                    return;
                }
                match read {
                    Ok(page) => {
                        if let Some(listed) = &page.page {
                            bench.pages.record_stamp(&place, listed);
                            bench.library.reading_stamp = Some(super::PageStamp::of(listed));
                        }
                        match &bench.library.view {
                            Some(view) => view.show(&page.html),
                            None => {
                                bench.library.view =
                                    open_view(&page.html, cx.weak_entity(), window, cx)
                            }
                        }
                    }
                    Err(error) => bench.library.failed = Some(error.to_string()),
                }
                if std::mem::take(&mut bench.library.pending_reload) {
                    if bench.library.view.is_some() {
                        bench.reload_library_reader(&place, std::slice::from_ref(&id), cx);
                    } else {
                        bench.read_in_library(&id, window, cx);
                    }
                }
                bench.parts.redraw_stage(cx);
            });
        })
        .detach();
        self.parts.redraw_stage(cx);
    }

    /// Re-fetches standalone HTML for the artifact currently open in the Library reader when it
    /// is overwritten in place, refreshing the live `PageView`.
    pub(crate) fn reload_library_reader(
        &mut self,
        place: &crate::hosts::Place,
        updated_ids: &[String],
        cx: &mut Context<Self>,
    ) {
        let Some(reading_id) = self.library.reading.clone() else {
            return;
        };
        if *place != self.place() || !updated_ids.iter().any(|id| id == &reading_id) {
            return;
        }
        if self.library.view.is_none() {
            self.library.pending_reload = true;
            return;
        }
        self.library.reading_gen = self.library.reading_gen.wrapping_add(1);
        let gen = self.library.reading_gen;
        self.library.pending_reload = false;
        let target = crate::core::Target::new(&self.asks, place.clone());
        let params = PageParams::new(&reading_id).without_picture().standalone();
        let asked = target.request_typed::<call::ReadPage>(params);
        let place = place.clone();
        cx.spawn(async move |bench, cx| {
            let Ok(page) = asked.await else {
                return;
            };
            let _ = bench.update(cx, |bench, cx| {
                if bench.library.reading_gen != gen
                    || bench.library.reading.as_deref() != Some(reading_id.as_str())
                    || bench.place() != place
                {
                    return;
                }
                let stamp = page.page.as_ref().map(super::PageStamp::of);
                if let Some(listed) = &page.page {
                    bench.pages.record_stamp(&place, listed);
                }
                if stamp.is_some() && stamp == bench.library.reading_stamp {
                    return;
                }
                bench.library.reading_stamp = stamp;
                if let Some(view) = &bench.library.view {
                    bench.library.failed = None;
                    view.show(&page.html);
                    bench.parts.redraw_stage(cx);
                }
            });
        })
        .detach();
    }

    fn close_reader(&mut self, cx: &mut Context<Self>) {
        self.library.put_down();
        self.parts.redraw_stage(cx);
    }

    fn leave_library(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.library.reading.is_some() {
            self.close_reader(cx);
        } else if !self.library.search.read(cx).value().is_empty() {
            self.library
                .search
                .update(cx, |search, cx| search.set_value("", window, cx));
        } else {
            self.leave_screen(window, cx);
        }
    }

    fn narrow_library(
        &mut self,
        scope: Option<Scope>,
        kind: Option<Option<Kind>>,
        cx: &mut Context<Self>,
    ) {
        if let Some(scope) = scope {
            self.library.scope = scope;
        }
        if let Some(kind) = kind {
            self.library.kind = kind;
        }
        self.parts.redraw_stage(cx);
    }

    fn share_from_library(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = self.pages.page(id) else {
            return;
        };
        let subject = SendSubject::Artifact {
            page_id: id.to_owned(),
            title: page.title.clone(),
            project: self.project().map(|project| project.id.clone()),
        };
        self.open_send_to_teammate(subject, window, cx);
    }
}

fn open_view(
    html: &str,
    bench: WeakEntity<Workbench>,
    window: &mut Window,
    cx: &mut App,
) -> Option<crate::page_view::View> {
    let (events, mut heard) = tokio::sync::mpsc::unbounded_channel();
    let view = crate::page_view::open(
        html,
        crate::page_view::Room::Fills(None),
        events,
        window,
        cx,
    );
    window
        .spawn(cx, async move |cx| {
            while let Some(event) = heard.recv().await {
                match event {
                    crate::page_view::PageEvent::Link(url) => {
                        let _ = cx.update(|_, cx| cx.open_url(&url));
                    }
                    crate::page_view::PageEvent::Escape => {
                        let _ = cx.update(|window, cx| {
                            let _ = bench.update(cx, |bench, cx| {
                                if bench.library.reading.is_some() {
                                    bench.close_reader(cx);
                                    bench.library.focus.focus(window, cx);
                                }
                            });
                        });
                    }
                    _ => {}
                }
            }
        })
        .detach();
    view
}

/// The Library in the stage's place: the gallery, or the artifact being read.
pub(crate) fn pane(bench: &Workbench, window: &Window, cx: &mut Context<Workbench>) -> AnyElement {
    let Some(project) = bench.project() else {
        return ui::pane(cx).into_any_element();
    };
    let (place, folder) = (bench.place(), folder_of(project));
    if !bench.pages.has_listed(&place, &folder) {
        let this = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = this.update(cx, |bench, cx| {
                let target = bench.target();
                bench.want_pages(&folder, target, cx)
            });
        });
    }
    let body = match &bench.library.reading {
        Some(id) => reader(bench, id, cx),
        None => gallery(bench, window, cx),
    };
    ui::pane(cx)
        .child(
            div()
                .key_context(CONTEXT)
                .track_focus(&bench.library.focus)
                .on_action(
                    cx.listener(|bench, _: &Leave, window, cx| bench.leave_library(window, cx)),
                )
                .size_full()
                .flex()
                .flex_col()
                .child(body),
        )
        .into_any_element()
}

fn bar(cx: &App) -> gpui_kit::Div {
    let t = Tokens::get(cx);
    div()
        .h(px(BAR))
        .flex_none()
        .flex()
        .items_center()
        .gap(theme::SPACE_2)
        .pl(px(SIDE))
        .pr(theme::SPACE_4)
        .border_b(theme::border())
        .border_color(t.line)
}

/// Keeps the gallery's width, which the bar and the grid lay themselves out by.
fn measure(bench: &Workbench, cx: &mut Context<Workbench>) -> impl IntoElement {
    let width = bench.library.width.clone();
    let this = cx.weak_entity();
    canvas(
        move |bounds, _, cx| {
            let wide: f32 = bounds.size.width.into();
            if (width.replace(wide) - wide).abs() > 0.5 {
                let this = this.clone();
                cx.defer(move |cx| {
                    let _ = this.update(cx, |bench, cx| bench.parts.redraw_stage(cx));
                });
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

fn vsep(cx: &App) -> gpui_kit::Div {
    let t = Tokens::get(cx);
    div()
        .w(theme::border())
        .h(px(18.))
        .mx(theme::SPACE_1)
        .bg(t.line)
}

fn gallery(bench: &Workbench, window: &Window, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let all = (bench.project())
        .and_then(|project| bench.pages.listed_in(&bench.place(), &folder_of(project)))
        .map_or(0, Vec::len);
    let found = bench.library_pages(cx);
    let shown = found.as_ref().map_or(0, Vec::len);
    let count = match shown == all {
        true => all.to_string(),
        false => t!("{shown} of {all}", shown = shown, all = all),
    };
    let lib = &bench.library;
    let wide = match lib.width.get() {
        0. => f32::MAX,
        wide => wide,
    };
    let one_row = wide >= ONE_ROW;
    let tab_pad = match one_row {
        true => theme::SPACE_2H,
        false => theme::SPACE_2,
    };
    let scopes = [
        (Scope::All, None, t!("All")),
        (
            Scope::Starred,
            Some(Icon::star(lib.scope == Scope::Starred)),
            t!("Starred"),
        ),
        (Scope::Shared, Some(Icon::Share), t!("Shared")),
        (
            Scope::FromTeammates,
            Some(Icon::Users),
            t!("From teammates"),
        ),
    ]
    .into_iter()
    .map(|(scope, glyph, label)| {
        let on = lib.scope == scope;
        // Two rows have no room for the chosen tab's icon beside its name.
        let glyph = glyph.filter(|_| one_row || !on);
        let named = on || glyph.is_none() || wide >= TAB_NAMES;
        let tint = match (on, scope) {
            (true, Scope::Starred) => t.warn,
            (true, _) => t.text_primary,
            (false, _) => t.text_tertiary,
        };
        div()
            .id(SharedString::from(format!("library-scope-{label}")))
            .role(gpui_kit::Role::Button)
            .aria_label(label)
            .map(|tab| match on {
                true => tab.min_w_0(),
                false => tab.flex_none(),
            })
            .h(px(26.))
            .px(tab_pad)
            .flex()
            .items_center()
            .gap(theme::SPACE_1H)
            .rounded(theme::radius_2())
            .text_color(if on { t.text_primary } else { t.text_secondary })
            .when(on, |tab| tab.bg(t.surface_chosen))
            .when(!on, |tab| tab.hover(|tab| tab.bg(t.surface_hover)))
            .children(glyph.map(|glyph| ui::icon(glyph, 13.).text_color(tint)))
            .map(|tab| match named {
                true => tab.child(ui::text(label, TEXT_XS_H, FontWeight::MEDIUM).truncate()),
                false => tab.tooltip(ui::tooltip(label)),
            })
            .clicks(cx.listener(move |bench, _, _, cx| bench.narrow_library(Some(scope), None, cx)))
    });
    let tabs = div()
        .flex()
        .min_w_0()
        .items_center()
        .gap(theme::SPACE_0)
        .children(scopes);
    let search = div()
        .flex_1()
        .min_w(px(SEARCH_MIN))
        .flex()
        .justify_end()
        .child(search(bench, one_row, window, cx));
    let types = div()
        .flex_none()
        .child(type_menu(bench, wide < TYPE_NAME, cx));
    let head = match one_row {
        true => bar(cx)
            .children((wide >= TITLE).then(|| {
                ui::text(t!("Library"), 15., FontWeight::SEMIBOLD)
                    .flex_none()
                    .text_color(t.text_primary)
            }))
            .children((wide >= COUNT).then(|| {
                ui::text(count, TEXT_XS, FontWeight::NORMAL)
                    .flex_none()
                    .text_color(t.text_tertiary)
            }))
            .child(tabs.when(wide >= TITLE, |tabs| tabs.ml(theme::SPACE_3)))
            .child(search)
            .child(vsep(cx).flex_none())
            .child(types),
        false => bar(cx)
            .h_auto()
            .flex_col()
            .items_stretch()
            .py(theme::SPACE_2H)
            // The first tab's words line up with the cards below, not its padding.
            .child(tabs.ml(-tab_pad))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme::SPACE_2)
                    .child(search)
                    .child(types),
            ),
    };
    let content = match found {
        None => div().flex_1().into_any_element(),
        Some(found) if found.is_empty() => empty(bench, all == 0, cx),
        Some(found) => grid(bench, found.len(), cx),
    };
    div()
        .size_full()
        .relative()
        .flex()
        .flex_col()
        .child(measure(bench, cx))
        .child(head)
        .child(content)
        .into_any_element()
}

fn search(
    bench: &Workbench,
    capped: bool,
    window: &Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let state = &bench.library.search;
    let focused = gpui_kit::Focusable::focus_handle(state.read(cx), cx).is_focused(window);
    let filled = !state.read(cx).value().is_empty();
    let clear = filled.then(|| {
        ui::IconButton::new("library-search-clear", Icon::Close, t!("Clear search"))
            .small()
            .glyph(12.)
            .on_click(cx.listener(|bench, _, window, cx| {
                (bench.library.search).update(cx, |search, cx| search.set_value("", window, cx));
            }))
    });
    div()
        .w_full()
        .when(capped, |field| field.max_w(px(216.)))
        .h(px(28.))
        .flex()
        .items_center()
        .gap(theme::SPACE_1H)
        .border_b(theme::border())
        .border_color(if focused { t.accent } else { t.line })
        .child(ui::icon(Icon::Search, 13.).text_color(t.text_tertiary))
        .child(
            div().flex_1().min_w_0().child(
                Input::new(state)
                    .appearance(false)
                    .bordered(false)
                    .p_0()
                    .text_size(theme::ui_text(TEXT_XS_H))
                    .text_color(t.text_primary),
            ),
        )
        .children(clear)
        .into_any_element()
}

fn type_menu(bench: &Workbench, icon_only: bool, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let kind = bench.library.kind;
    let counts = (bench.project())
        .and_then(|project| bench.pages.listed_in(&bench.place(), &folder_of(project)))
        .map(|listed| {
            let scope = bench.library.scope;
            let mut counts = HashMap::new();
            for page in listed.iter().filter(|page| scope.holds(page)) {
                *counts.entry(Kind::of(page)).or_insert(0usize) += 1;
            }
            counts
        })
        .unwrap_or_default();
    let (glyph, label) = kind.map_or((Icon::LayoutGrid, t!("All types")), |kind| {
        (kind.icon(), kind.label())
    });
    let trigger = ui::Button::new("library-type", label, ui::Variant::Ghost)
        .icon(glyph)
        .trail(ui::icon(Icon::ChevronDown, 12.).text_color(t.text_tertiary))
        .icon_only(icon_only)
        .sized(28., 10., TEXT_XS_H)
        .pressed(kind.is_some());
    let bench_handle = cx.weak_entity();
    let options: Vec<(Option<Kind>, Icon, &'static str, usize)> = std::iter::once((
        None,
        Icon::LayoutGrid,
        t!("All types"),
        counts.values().sum(),
    ))
    .chain(Kind::ALL.into_iter().map(|each| {
        (
            Some(each),
            each.icon(),
            each.label(),
            counts.get(&each).copied().unwrap_or(0),
        )
    }))
    .collect();
    ui::menu_button(
        "library-type-menu",
        Anchor::TopRight,
        trigger,
        move |mut popup, _, _| {
            for (index, (option, glyph, label, count)) in options.iter().copied().enumerate() {
                let on = option == kind;
                let handle = bench_handle.clone();
                popup = popup.item(
                    PopupMenuItem::element(move |_, cx| {
                        let t = Tokens::get(cx);
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(theme::SPACE_2)
                            .child(ui::icon(glyph, 14.).text_color(t.text_secondary))
                            .child(ui::text(label, TEXT_XS_H, FontWeight::NORMAL))
                            .child(
                                ui::text(count.to_string(), TEXT_2XS, FontWeight::NORMAL)
                                    .ml_auto()
                                    .text_color(t.text_tertiary),
                            )
                            .child(
                                ui::icon(Icon::Check, 14.)
                                    .text_color(t.accent)
                                    .when(!on, |check| check.invisible()),
                            )
                    })
                    .on_click(move |_, _, cx| {
                        let _ = handle
                            .update(cx, |bench, cx| bench.narrow_library(None, Some(option), cx));
                    }),
                );
                if index == 0 {
                    popup = popup.separator();
                }
            }
            popup
        },
    )
    .into_any_element()
}

fn empty(bench: &Workbench, nothing_yet: bool, cx: &mut Context<Workbench>) -> AnyElement {
    let lib = &bench.library;
    let query = lib.search.read(cx).value().to_string();
    let reason = match () {
        _ if query.trim().is_empty() && lib.scope == Scope::FromTeammates => {
            t!("Chats, artifacts and screenshots teammates send you show up here.").to_owned()
        }
        _ if nothing_yet => {
            t!("Artifacts your agents make for this project show up here.").to_owned()
        }
        _ if !query.trim().is_empty() => t!("No item matches \"{query}\".", query = query.trim()),
        _ if lib.scope == Scope::Starred => t!("Star an item to keep it here.").to_owned(),
        _ if lib.scope == Scope::Shared => t!("Items you share by link show up here.").to_owned(),
        _ => t!("Nothing of this type yet.").to_owned(),
    };
    let reset = (!nothing_yet).then(|| {
        ui::Button::new("library-reset", t!("Show everything"), ui::Variant::Outline).on_click(
            cx.listener(|bench, _, window, cx| {
                bench
                    .library
                    .search
                    .update(cx, |search, cx| search.set_value("", window, cx));
                bench.narrow_library(Some(Scope::All), Some(None), cx);
            }),
        )
    });
    let mut state = ui::EmptyState::new(Icon::Library, t!("Nothing here yet")).why(reason);
    if let Some(reset) = reset {
        state = state.action(reset);
    }
    state.filling().into_any_element()
}

fn grid(bench: &Workbench, found: usize, cx: &mut Context<Workbench>) -> AnyElement {
    let width = bench.library.width.clone();
    let columns = match width.get() {
        0. => 4,
        wide => (((wide - SIDE * 2. + GAP) / (CARD_MIN + GAP)).floor() as usize).max(1),
    };
    let room = (width.get() - SIDE * 2.).max(0.);
    // Rows are as tall as their width makes them, so they wait for it to be measured.
    let rows = (width.get() > 0.).then(|| {
        uniform_list(
            "library-grid",
            found.div_ceil(columns),
            cx.processor(
                move |bench: &mut Workbench, shown: Range<usize>, window, cx| {
                    bench.library.cards.borrow_mut().drawing();
                    let found = bench.library_pages(cx).unwrap_or_default();
                    let rows: Vec<_> = (found.chunks(columns).skip(shown.start).take(shown.len()))
                        .map(|chunk| {
                            let spare = columns - chunk.len();
                            div()
                                .w(px(room))
                                .flex()
                                .gap(px(GAP))
                                .pb(px(GAP))
                                .children(chunk.iter().map(|page| card(bench, page, window, cx)))
                                .children((0..spare).map(|_| div().flex_1().min_w_0()))
                        })
                        .collect();
                    let dark = Tokens::get(cx).dark;
                    let place = bench.place();
                    {
                        let mut cards = bench.library.cards.borrow_mut();
                        for chunk in found.chunks(columns).skip(shown.end).take(2) {
                            for page in chunk {
                                cards.prefetch(page, &place, dark);
                            }
                        }
                    }
                    bench.take_card_pictures(cx);
                    rows
                },
            ),
        )
        .size_full()
        .pt(theme::SPACE_5)
        .px(px(SIDE))
        .pb(px(32. - GAP))
    });
    div().flex_1().min_h_0().children(rows).into_any_element()
}

fn card(
    bench: &Workbench,
    page: &ListedPage,
    window: &Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let kind = Kind::of(page);
    let glyph = move || ui::icon(kind.icon(), 22.).text_color(t.text_disabled);
    let corner = (theme::radius_3() - theme::border()).max(px(0.));
    let picture = (bench.library.cards.borrow_mut()).picture(page, &bench.place(), t.dark);
    let media = match picture {
        Some(path) => {
            let fallback = RefCell::new(Some(glyph()));
            let longest = px(240. * window.scale_factor().min(2.));
            img(crate::picture::Picture::File(path).source_at(longest))
                .size_full()
                .rounded_t(corner)
                .object_fit(ObjectFit::Fill)
                .with_fallback(move || {
                    let mark = fallback.borrow_mut().take();
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .children(mark)
                        .into_any_element()
                })
                .into_any_element()
        }
        None => glyph().into_any_element(),
    };
    let (when, face, unread) = match &page.from_teammate {
        Some(sender) => (
            format!(
                "{} \u{b7} {}",
                sender.person.name,
                ui::time::age(sender.received_at)
            ),
            Some(super::list::sender_face(sender, bench, cx)),
            super::list::unread_dot(sender, Tokens::get(cx)),
        ),
        None => (ui::time::age(page.shown_at), None, None),
    };
    let id = page.id.clone();
    let screenshot = (page.from_teammate.as_ref())
        .filter(|sender| sender.kind == ReceivedKind::Screenshot)
        .map(|_| page.clone());
    let share = {
        let id = id.clone();
        ui::IconButton::new(
            SharedString::from(format!("library-share-{id}")),
            Icon::Share,
            t!("Share"),
        )
        .small()
        .glyph(13.)
        .on_click(cx.listener(move |bench, _, window, cx| {
            cx.stop_propagation();
            bench.share_from_library(&id, window, cx);
        }))
    };
    let star = star_button(format!("library-star-{id}"), &id, page.pinned, cx);
    let versions = (page.versions > 1).then(|| {
        ui::mono(format!("v{}", page.versions), TEXT_2XS, cx)
            .px(theme::SPACE_1)
            .rounded(theme::radius_1())
            .bg(t.surface_hover)
            .text_color(t.text_tertiary)
    });
    let shared = page.shared.is_some().then(|| {
        div()
            .flex()
            .items_center()
            .gap(theme::SPACE_1)
            .child(ui::text("·", TEXT_2XS_H, FontWeight::NORMAL))
            .child(ui::icon(Icon::Share, 11.))
            .child(ui::text(t!("Shared"), TEXT_2XS_H, FontWeight::NORMAL))
    });
    div()
        .id(SharedString::from(format!("library-card-{id}")))
        .group("library-card")
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .rounded(theme::radius_3())
        .overflow_hidden()
        .border(theme::border())
        .border_color(t.border)
        .bg(t.surface_raised)
        .hover(|card| card.border_color(t.border_strong))
        .child(
            div()
                .relative()
                .w_full()
                .aspect_ratio(1.6)
                .rounded_t(corner)
                .bg(t.surface_sunken)
                .flex()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .child(media)
                .child(
                    div()
                        .absolute()
                        .top(theme::SPACE_2)
                        .right(theme::SPACE_2)
                        .rounded(theme::radius_2())
                        .bg(t.surface_overlay)
                        .opacity(0.)
                        .group_hover("library-card", |share| share.opacity(1.))
                        .child(share),
                ),
        )
        .child(
            div()
                .pt(px(9.))
                .pr(px(10.))
                .pb(px(10.))
                .pl(px(11.))
                .border_t(theme::border())
                .border_color(t.line_soft)
                .flex()
                .flex_col()
                .gap(theme::SPACE_1)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme::SPACE_1H)
                        .child(ui::icon(kind.icon(), 13.).text_color(t.text_tertiary))
                        .child(
                            ui::text(page.title.clone(), TEXT_SM, FontWeight::MEDIUM)
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(t.text_primary),
                        )
                        .children(versions)
                        .child(star),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme::SPACE_1)
                        .text_color(t.text_tertiary)
                        .children(face)
                        .child(
                            ui::text(when, TEXT_2XS_H, FontWeight::NORMAL)
                                .min_w_0()
                                .truncate(),
                        )
                        .children(shared)
                        .children(unread.map(|dot| dot.ml_auto())),
                ),
        )
        .clicks(cx.listener(move |bench, _, window, cx| match &screenshot {
            Some(page) => bench.open_received_item(page.clone(), window, cx),
            None => bench.read_in_library(&id, window, cx),
        }))
        .into_any_element()
}

fn star_button(key: String, id: &str, pinned: bool, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let label = if pinned { t!("Unstar") } else { t!("Star") };
    let id = id.to_owned();
    ui::IconButton::new(SharedString::from(key), Icon::star(pinned), label)
        .small()
        .glyph(13.)
        .when(pinned, |star| star.tint(t.warn))
        .on_click(cx.listener(move |bench, _, _, cx| {
            cx.stop_propagation();
            bench.pin_page(&id, !pinned, cx);
            bench.parts.redraw_stage(cx);
        }))
        .into_any_element()
}

fn reader(bench: &Workbench, id: &str, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let lib = &bench.library;
    let page = bench.pages.page(id);
    let found = bench.library_pages(cx).unwrap_or_default();
    let at = found.iter().position(|each| each.id == id);
    let step = |by: isize| {
        let at = at? as isize + by;
        (at >= 0)
            .then(|| found.get(at as usize))
            .flatten()
            .map(|page| page.id.clone())
    };
    let (before, after) = (step(-1), step(1));
    let back = ui::Button::new("library-back", t!("Library"), ui::Variant::Ghost)
        .icon(Icon::ArrowLeft)
        .sized(28., 8., TEXT_XS_H)
        .on_click(cx.listener(|bench, _, _, cx| bench.close_reader(cx)));
    let title = page.map_or_else(String::new, |page| page.title.clone());
    let subtitle = page.map(|page| {
        let mut words = vec![Kind::of(page).one().to_owned()];
        if page.versions > 1 {
            words.push(format!("v{}", page.versions));
        }
        let came = (page.from_teammate.as_ref()).map_or(page.shown_at, |it| it.received_at);
        words.push(ui::time::age(came));
        if page.shared.is_some() {
            words.push(t!("Shared").to_owned());
        }
        words.join(" · ")
    });
    let star = page.map(|page| star_button(format!("library-read-star-{id}"), id, page.pinned, cx));
    let go = |key: &'static str,
              glyph: Icon,
              label: &'static str,
              to: Option<String>,
              cx: &mut Context<Workbench>| {
        ui::IconButton::new(key, glyph, label)
            .disabled(to.is_none())
            .on_click(cx.listener(move |bench, _, window, cx| {
                if let Some(to) = &to {
                    bench.read_in_library(to, window, cx);
                }
            }))
    };
    let share_id = id.to_owned();
    let head = bar(cx)
        .child(back)
        .child(vsep(cx))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme::SPACE_1)
                        .min_w_0()
                        .child(
                            ui::text(title, 13.5, FontWeight::SEMIBOLD)
                                .truncate()
                                .text_color(t.text_primary),
                        )
                        .children(star),
                )
                .children(subtitle.map(|words| {
                    ui::text(words, TEXT_2XS_H, FontWeight::NORMAL).text_color(t.text_tertiary)
                })),
        )
        .child(go(
            "library-prev",
            Icon::ChevronLeft,
            t!("Previous"),
            before,
            cx,
        ))
        .child(go("library-next", Icon::Chevron, t!("Next"), after, cx))
        .child(vsep(cx))
        .child(
            ui::Button::new("library-share", t!("Share"), ui::Variant::Outline)
                .icon(Icon::Share)
                .sized(28., 10., TEXT_XS_H)
                .on_click(cx.listener(move |bench, _, window, cx| {
                    bench.share_from_library(&share_id, window, cx)
                })),
        );
    let sender = (page.and_then(|page| page.from_teammate.as_ref()))
        .map(|sender| crate::desk::received_item_ribbon(bench, sender, cx));
    let shown: AnyElement = match (&lib.view, &lib.failed) {
        (_, Some(error)) => note(
            t!("This artifact can't be shown: {error}", error = error),
            cx,
        ),
        (Some(view), None) => {
            gpui_native_view::native_view(SharedString::from("library-reader"), &view.surface)
                .track_focus(&lib.reader_focus)
                .size_full()
                .into_any_element()
        }
        (None, None) => note(t!("Opening…").to_owned(), cx),
    };
    let body = div()
        .relative()
        .flex_1()
        .min_h_0()
        .bg(t.surface_sunken)
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .bottom(px(lib.foot_height.get()))
                .child(shown),
        )
        .children(lib.foot.clone());
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(head)
        .children(sender)
        .child(body)
        .into_any_element()
}

fn note(words: String, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(ui::text(words, TEXT_XS, FontWeight::NORMAL).text_color(t.text_tertiary))
        .into_any_element()
}

/// The shared composer floating at the reader's foot, writing to the project's chief about the
/// artifact being read.
pub(crate) struct ReaderFoot {
    bench: WeakEntity<Workbench>,
    height: Rc<Cell<f32>>,
}

impl Render for ReaderFoot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let made = self.bench.update(cx, |bench, cx| {
            let id = bench.library.reading.clone()?;
            let chief = crate::agents::chief_id(bench.project()?)?;
            let name = bench.agent_by_id(chief)?.name.unwrap_or_default();
            let hint = t!("Message @{name} about this artifact", name = name);
            let owner = crate::calls::reply::page_owner(&id, chief);
            let view = bench.reply_view(&owner, hint.into(), window, cx)?;
            Some((owner, view))
        });
        let Some((owner, view)) = made.ok().flatten() else {
            self.height.set(0.);
            return div().into_any_element();
        };
        let column = crate::calls::composer_column(&owner, view, &self.bench, cx);
        let (bench, height) = (self.bench.clone(), self.height.clone());
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .px(theme::SPACE_4)
            .pb(theme::SPACE_2)
            .on_children_prepainted(move |bounds, _, cx| {
                let tall: f32 = bounds
                    .first()
                    .map_or(0., |column| column.size.height.into());
                if (height.replace(tall) - tall).abs() > 0.5 {
                    let bench = bench.clone();
                    cx.defer(move |cx| {
                        let _ = bench.update(cx, |bench, cx| bench.parts.redraw_stage(cx));
                    });
                }
            })
            .child(column)
            .into_any_element()
    }
}
