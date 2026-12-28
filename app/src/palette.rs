//! The pickers that rise over the stage, one at a time: the command deck, the
//! agent palette, the project picker, New… and the themes. Each fills a list of
//! rows; the person types to narrow it, moves through it and picks one.

use crate::ui::Clicks;
use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, list, px, Anchor, AnyElement, App, AppContext, Context, Entity, FocusHandle, FontWeight,
    Hsla, InteractiveElement, IntoElement, KeyBinding, KeyDownEvent, ListAlignment, ListState,
    MouseButton, ParentElement, SharedString, Styled, Subscription, Window,
};

use crate::icons::Icon;
use crate::theme::{
    self, Tokens, SPACE_0, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, TEXT_3XS, TEXT_3XS_H, TEXT_MD,
    TEXT_SM, TEXT_XL,
};
use crate::ui;
use crate::ui::list_picker::{self, Choose, Close, Next, PageDown, PageUp, Previous};
use crate::workbench::Workbench;

const ROW_HEIGHT: f32 = 30.;
pub(crate) const HEAD_HEIGHT: f32 = 54.;
const INSET: f32 = ui::FLOAT_INSET;
/// A hairline between groups, with the room around it.
const RULE_HEIGHT: f32 = 17.;
const SHOWN: usize = 200;
const NUMBER_WIDTH: f32 = 8.;
/// A row too narrow cuts its detail before its title.
pub(crate) const META_GIVES_WAY: f32 = 1000.;
/// Room for the word after a row's dot, so the dots line up down the list.
const STATE_WIDTH: f32 = 42.;
const PAGE: isize = 8;
/// The strip some palettes keep under their list, for the row chosen.
const FOOT_HEIGHT: f32 = 40.;

pub fn install(cx: &mut App) {
    let context = "Palette > Input";
    list_picker::bind(context, list_picker::Tab::Steps, cx);
    cx.bind_keys([
        KeyBinding::new("pagedown", PageDown, Some(context)),
        KeyBinding::new("pageup", PageUp, Some(context)),
    ]);
}

/// What a row shows before its title.
#[derive(Clone)]
pub enum Mark {
    Icon(Icon),
    /// A project or folder, in the green the rail draws places in.
    Place(Icon),
    /// A project, as its row in the rail is marked.
    Project(crate::rail::PlaceMark),
    /// An agent's CLI, in its brand colour.
    Agent(String),
    /// An open agent: its face, or its CLI's mark when faces are off.
    Open(Box<crate::agents::rows::AgentRow>),
}

#[derive(Clone)]
pub struct Row {
    /// What the palette's chooser is told was picked.
    pub key: SharedString,
    pub title: SharedString,
    /// The small words after the title, such as a command's category.
    pub meta: SharedString,
    /// The meta is a path, drawn in the mono face.
    pub meta_is_path: bool,
    /// The keys that do the same, drawn at the end.
    pub keys: Option<SharedString>,
    /// An agent's @name, dimmed after its title.
    pub handle: Option<SharedString>,
    /// What an open agent is doing, drawn in place of the meta as the rail draws it.
    pub state: Option<sikemux_view::turn::TurnState>,
    pub mark: Option<Mark>,
    /// The heading the row sits under while nothing is typed.
    pub group: Option<SharedString>,
    pub disabled: bool,
    /// The palette's armed choice does not reach this row, which says so while it is chosen.
    pub unarmed: bool,
    /// Made from what is typed, it comes after the rows typing matches rather than before them.
    pub trailing: bool,
    /// Made from what is typed, it comes after the rows holding all of it, such as the folders a
    /// half-typed path is on the way to, but before those only holding its letters in order.
    pub after_whole: bool,
    /// Whether what the row reaches answers now, as a dot before its meta.
    pub tone: Option<ui::Tone>,
    /// What the row can do besides being picked, in the menu of a right-click and of the ⋯ that
    /// takes its meta's place while it is highlighted.
    pub also_does: Option<AlsoDoes>,
    /// What the chooser needs besides the key, such as the branch of a worktree's path.
    pub about: Option<SharedString>,
    /// Everything typing matches against.
    pub search: String,
}

/// A second thing a row does, closing the palette first as picking it would.
#[derive(Clone)]
pub struct AlsoDoes {
    label: SharedString,
    icon: Icon,
    work: Rc<dyn Fn(&mut Workbench)>,
}

impl Row {
    pub fn new(key: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        let title = title.into();
        Self {
            key: key.into(),
            search: title.to_string(),
            title,
            meta: SharedString::default(),
            meta_is_path: false,
            keys: None,
            handle: None,
            state: None,
            mark: None,
            group: None,
            disabled: false,
            unarmed: false,
            trailing: false,
            after_whole: false,
            tone: None,
            also_does: None,
            about: None,
        }
    }

    pub fn about(mut self, about: impl Into<SharedString>) -> Self {
        self.about = Some(about.into());
        self
    }

    pub fn tone(mut self, tone: ui::Tone) -> Self {
        self.tone = Some(tone);
        self
    }

    pub fn also_does(
        mut self,
        icon: Icon,
        label: impl Into<SharedString>,
        work: impl Fn(&mut Workbench) + 'static,
    ) -> Self {
        self.also_does = Some(AlsoDoes {
            label: label.into(),
            icon,
            work: Rc::new(work),
        });
        self
    }

    pub fn trailing(mut self) -> Self {
        self.trailing = true;
        self
    }

    pub fn after_whole(mut self) -> Self {
        self.after_whole = true;
        self
    }

    pub fn unarmed(mut self, unarmed: bool) -> Self {
        self.unarmed = unarmed;
        self
    }

    pub fn meta(mut self, meta: impl Into<SharedString>) -> Self {
        self.meta = meta.into();
        self
    }

    pub fn path(mut self, path: impl Into<SharedString>) -> Self {
        self.meta = path.into();
        self.meta_is_path = true;
        self
    }

    pub fn handle(mut self, handle: Option<SharedString>) -> Self {
        self.handle = handle;
        self
    }

    pub fn state(mut self, state: Option<sikemux_view::turn::TurnState>) -> Self {
        self.state = state;
        self
    }

    pub fn keys(mut self, keys: Option<SharedString>) -> Self {
        self.keys = keys;
        self
    }

    pub fn mark(mut self, mark: Mark) -> Self {
        self.mark = Some(mark);
        self
    }

    pub fn group(mut self, group: impl Into<SharedString>) -> Self {
        self.group = Some(group.into());
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Words typing finds the row by besides its title.
    pub fn also(mut self, words: &str) -> Self {
        self.search.push(' ');
        self.search.push_str(words);
        self
    }
}

type Pick = Rc<dyn Fn(&Row, &mut Workbench, &mut Window, &mut Context<Workbench>)>;
type Leave = Rc<dyn Fn(&mut Workbench, &mut Window, &mut Context<Workbench>)>;
type Typed = Rc<dyn Fn(&str) -> Option<Row>>;
type Foot = Rc<dyn Fn(&Row, &Workbench, &mut Context<Workbench>) -> Option<AnyElement>>;

/// One palette as its opener describes it.
pub struct Spec {
    /// Which palette it is, so the shortcut that opened it closes it again.
    pub id: &'static str,
    pub placeholder: SharedString,
    /// What the list says when typing matches nothing.
    pub empty: SharedString,
    pub rows: Vec<Row>,
    pub width: f32,
    pub pick: Pick,
    /// Heard each time the highlight moves, for a palette that shows its row
    /// before it is picked.
    pub browse: Option<Pick>,
    /// Heard when the palette closes with nothing picked.
    pub cancel: Option<Leave>,
    /// Heard after each change to what is typed, and once the palette closes however it does.
    pub typing: Option<Leave>,
    /// The row highlighted while nothing is typed, such as the theme worn now.
    pub start: Option<SharedString>,
    /// A choice beside the field that the pick reads, such as the mode an agent starts in.
    pub choice: Option<Choice>,
    /// Buttons beside the field that do what the rows cannot, such as opening a folder.
    pub asides: Vec<Aside>,
    /// A row made from what is typed, offered first, such as a folder named by its path.
    typed: Option<Typed>,
    /// A row offered under a hairline at the end of every list, such as editing the file the
    /// rows come from.
    last: Option<Row>,
    /// A strip under the list about the row chosen, such as the project folder it lies in.
    foot: Option<Foot>,
    /// Drawn as the command deck: wider and taller, its rows' words in tracked capitals and
    /// their keys in keycaps.
    deck: bool,
    /// Rises over the stage alone, leaving the rails as they are.
    on_stage: bool,
    /// Its groups are parted by hairlines rather than headed by their names.
    ruled: bool,
    /// Its rows are numbered while nothing is typed, and a number's key picks its row.
    numbered: bool,
}

/// A button beside the palette's field: its icon, what it says it does, and what it does.
pub struct Aside {
    pub icon: Icon,
    pub label: SharedString,
    pub press: Leave,
}

/// A few words to choose between beside the palette's field, and which is chosen now.
#[derive(Clone)]
pub struct Choice {
    pub options: Vec<(Icon, SharedString)>,
    pub chosen: Rc<Cell<usize>>,
    /// The option that lets go of a safeguard, drawn loud while chosen.
    pub armed: Option<usize>,
}

impl Choice {
    fn armed_now(&self) -> bool {
        self.armed == Some(self.chosen.get())
    }
}

impl Spec {
    pub fn new(
        id: &'static str,
        placeholder: impl Into<SharedString>,
        rows: Vec<Row>,
        pick: impl Fn(&Row, &mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
    ) -> Self {
        Self {
            id,
            placeholder: placeholder.into(),
            empty: t!("no matches").into(),
            rows,
            width: 560.,
            pick: Rc::new(pick),
            browse: None,
            cancel: None,
            typing: None,
            start: None,
            choice: None,
            asides: Vec::new(),
            typed: None,
            last: None,
            foot: None,
            deck: false,
            numbered: false,
            on_stage: false,
            ruled: false,
        }
    }

    pub fn on_stage(mut self) -> Self {
        self.on_stage = true;
        self
    }

    pub fn ruled(mut self) -> Self {
        self.ruled = true;
        self
    }

    pub fn numbered(mut self) -> Self {
        self.numbered = true;
        self
    }

    pub fn deck(mut self) -> Self {
        self.deck = true;
        self.width = 680.;
        self
    }

    pub fn choice(mut self, choice: Choice) -> Self {
        self.choice = Some(choice);
        self
    }

    pub fn aside(
        mut self,
        icon: Icon,
        label: impl Into<SharedString>,
        press: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
    ) -> Self {
        self.asides.push(Aside {
            icon,
            label: label.into(),
            press: Rc::new(press),
        });
        self
    }

    pub fn typed(mut self, typed: impl Fn(&str) -> Option<Row> + 'static) -> Self {
        self.typed = Some(Rc::new(typed));
        self
    }

    pub fn last(mut self, row: Row) -> Self {
        self.last = Some(row);
        self
    }

    pub fn foot(
        mut self,
        foot: impl Fn(&Row, &Workbench, &mut Context<Workbench>) -> Option<AnyElement> + 'static,
    ) -> Self {
        self.foot = Some(Rc::new(foot));
        self
    }

    pub fn start(mut self, key: SharedString) -> Self {
        self.start = Some(key);
        self
    }

    pub fn empty(mut self, empty: impl Into<SharedString>) -> Self {
        self.empty = empty.into();
        self
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }

    pub fn browse(
        mut self,
        browse: impl Fn(&Row, &mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
    ) -> Self {
        self.browse = Some(Rc::new(browse));
        self
    }

    pub fn cancel(
        mut self,
        cancel: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
    ) -> Self {
        self.cancel = Some(Rc::new(cancel));
        self
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Line {
    Heading(usize),
    Row(usize),
    Rule,
}

impl Line {
    fn height(self) -> f32 {
        match self {
            Line::Rule => RULE_HEIGHT,
            _ => crate::theme::dense(ROW_HEIGHT),
        }
    }
}

pub struct Palette {
    spec: Spec,
    input: Entity<InputState>,
    /// How many of the spec's rows its opener gave, before the one made from what is typed.
    given: usize,
    lines: Vec<Line>,
    selected: Option<usize>,
    list: ListState,
    /// What had focus before the palette took it, to hand it back.
    before: Option<FocusHandle>,
    _typing: Subscription,
}

impl Palette {
    pub fn id(&self) -> &'static str {
        self.spec.id
    }

    fn numbering(&self, cx: &App) -> bool {
        self.spec.numbered && self.input.read(cx).value().is_empty()
    }

    /// The number `line` goes by in a numbered palette while nothing is typed.
    fn number_of(&self, line: usize, cx: &App) -> Option<usize> {
        let numbering = self.numbering(cx);
        let rows = (self.lines.iter())
            .take(line.saturating_add(1))
            .filter(|line| matches!(line, Line::Row(_)))
            .count();
        let numbered = numbering && matches!(self.lines.get(line), Some(Line::Row(_)));
        numbered.then_some(rows).filter(|number| *number <= 9)
    }

    /// The line a number's key picks in a numbered palette while nothing is typed.
    fn line_numbered(&self, number: usize, cx: &App) -> Option<usize> {
        (0..self.lines.len()).find(|&line| self.number_of(line, cx) == Some(number))
    }

    fn filter(&mut self, query: &str) {
        self.spec.rows.truncate(self.given);
        let typed = self
            .spec
            .typed
            .as_ref()
            .and_then(|typed| typed(query.trim()));
        let rows = &self.spec.rows;
        self.lines = if self.spec.ruled {
            ruled(rows, query.trim())
        } else if query.trim().is_empty() {
            let mut lines = Vec::with_capacity(rows.len() + 4);
            let mut group = None;
            for (place, row) in rows.iter().enumerate() {
                if row.group.is_some() && row.group != group {
                    lines.push(Line::Heading(place));
                    group = row.group.clone();
                }
                lines.push(Line::Row(place));
            }
            lines
        } else {
            crate::fuzzy::rank(query, rows.iter().map(|row| row.search.as_str()), SHOWN)
                .into_iter()
                .map(Line::Row)
                .collect()
        };
        let mut trailing = 0;
        if let Some(row) = typed {
            let line = Line::Row(self.spec.rows.len());
            let trails = row.trailing || (row.after_whole && holds_whole(rows, query.trim()));
            match trails {
                true => {
                    self.lines.push(line);
                    trailing += 1;
                }
                false => self.lines.insert(0, line),
            }
            self.spec.rows.push(row);
        }
        if let Some(row) = self.spec.last.clone() {
            let tail = self.lines.len() - trailing;
            self.lines.push(Line::Row(self.spec.rows.len()));
            self.spec.rows.push(row);
            if tail > 0 {
                self.lines.insert(tail, Line::Rule);
            }
        }
        self.list.reset(self.lines.len());
        self.select(self.opening_line(query));
    }

    /// The line highlighted when the list is drawn afresh for `query`.
    fn opening_line(&self, query: &str) -> Option<usize> {
        let start = self
            .spec
            .start
            .clone()
            .filter(|_| query.trim().is_empty())
            .and_then(|key| self.line_of(&key));
        start.or_else(|| self.step_from(None, 1))
    }

    fn line_of(&self, key: &SharedString) -> Option<usize> {
        let rows = &self.spec.rows;
        self.lines
            .iter()
            .position(|line| matches!(line, Line::Row(place) if rows.get(*place).is_some_and(|row| row.key == *key)))
    }

    /// What is typed in its field.
    pub fn query(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    /// Gives the field its focus back, after a control in the palette took it.
    pub fn refocus(&self, window: &mut Window, cx: &mut App) {
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }

    /// The key of the row highlighted now.
    pub fn highlighted(&self) -> Option<SharedString> {
        self.selected
            .and_then(|line| self.row(line))
            .map(|row| row.key.clone())
    }

    /// Puts `row` under the hairline in place of the last row its opener gave, from the next
    /// refill on.
    pub fn last_row(&mut self, row: Row) {
        self.spec.last = Some(row);
    }

    /// Offers `rows` in place of what it offered, keeping what the person typed
    /// and the row they had reached.
    pub fn refill(&mut self, rows: Vec<Row>, cx: &App) {
        let query = self.input.read(cx).value().to_string();
        let reached = (self.selected != self.opening_line(&query))
            .then(|| self.highlighted())
            .flatten();
        self.given = rows.len();
        self.spec.rows = rows;
        self.filter(&query);
        if let Some(line) = reached.and_then(|key| self.line_of(&key)) {
            self.select(Some(line));
        }
    }

    /// Re-runs the current query filter without replacing the base rows, keeping the
    /// highlighted row when it still matches.
    pub fn refilter(&mut self, cx: &App) {
        let query = self.input.read(cx).value().to_string();
        let reached = (self.selected != self.opening_line(&query))
            .then(|| self.highlighted())
            .flatten();
        self.filter(&query);
        if let Some(line) = reached.and_then(|key| self.line_of(&key)) {
            self.select(Some(line));
        }
    }

    fn choosable(&self, line: usize) -> bool {
        matches!(self.lines.get(line), Some(Line::Row(place)) if self.spec.rows.get(*place).is_some_and(|row| !row.disabled))
    }

    /// The next row that can be picked `by` lines on from `from`, wrapping.
    fn step_from(&self, from: Option<usize>, by: isize) -> Option<usize> {
        let count = self.lines.len() as isize;
        let start = from.map_or(if by > 0 { -1 } else { count }, |from| from as isize);
        (1..=count)
            .map(|step| (start + by.signum() * step).rem_euclid(count) as usize)
            .find(|&line| self.choosable(line))
    }

    fn step(&mut self, by: isize) {
        let mut at = self.selected;
        for _ in 0..by.unsigned_abs() {
            at = self.step_from(at, by);
        }
        self.select(at);
    }

    fn select(&mut self, line: Option<usize>) {
        self.selected = line;
        if let Some(line) = line {
            self.list.scroll_to_reveal_item(line);
        }
    }

    fn row(&self, line: usize) -> Option<&Row> {
        match self.lines.get(line)? {
            Line::Row(place) => self.spec.rows.get(*place),
            Line::Heading(_) | Line::Rule => None,
        }
    }
}

fn holds_whole(rows: &[Row], query: &str) -> bool {
    let query = query.to_lowercase();
    (rows.iter()).any(|row| row.search.to_lowercase().contains(&query))
}

/// The lines of a palette whose groups are parted by hairlines: each group in its order,
/// narrowed to what `query` finds in it and kept in its order, a rule between groups that show.
fn ruled(rows: &[Row], query: &str) -> Vec<Line> {
    let mut lines = Vec::with_capacity(rows.len() + 2);
    let mut start = 0;
    while let Some(tail @ [first, ..]) = rows.get(start..) {
        let length = (tail.iter())
            .position(|row| row.group != first.group)
            .unwrap_or(tail.len());
        let end = start + length;
        let found: Vec<usize> = if query.is_empty() {
            (start..end).collect()
        } else {
            let mut found: Vec<usize> = crate::fuzzy::rank(
                query,
                tail.iter().take(length).map(|row| row.search.as_str()),
                SHOWN,
            )
            .into_iter()
            .map(|place| start + place)
            .collect();
            found.sort_unstable();
            found
        };
        if !found.is_empty() && !lines.is_empty() {
            lines.push(Line::Rule);
        }
        lines.extend(found.into_iter().map(Line::Row));
        start = end;
    }
    lines
}

impl Workbench {
    /// Opens `spec`'s palette in place of any other, or closes it when it is
    /// the one open.
    pub fn toggle_palette(&mut self, spec: Spec, window: &mut Window, cx: &mut Context<Self>) {
        let same = self
            .overlays
            .palette
            .as_ref()
            .is_some_and(|open| open.id() == spec.id);
        self.close_palette(window, cx);
        if same {
            return;
        }
        self.close_finder(window, cx);
        let before = window.focused(cx);
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(spec.placeholder.clone()));
        let typing = cx.subscribe_in(
            &input,
            window,
            |bench, input, event: &InputEvent, window, cx| {
                if let InputEvent::Change = event {
                    let query = input.read(cx).value().to_string();
                    let typing = bench.overlays.palette.as_mut().and_then(|palette| {
                        palette.filter(&query);
                        palette.spec.typing.clone()
                    });
                    if let Some(typing) = typing {
                        typing(bench, window, cx);
                    }
                    bench.browse(window, cx);
                    bench.parts.redraw(&bench.parts.finder, cx);
                }
            },
        );
        input.update(cx, |state, cx| state.focus(window, cx));
        let mut palette = Palette {
            given: spec.rows.len(),
            spec,
            input,
            lines: Vec::new(),
            selected: None,
            list: ListState::new(
                0,
                ListAlignment::Top,
                px(crate::theme::dense(ROW_HEIGHT) * 8.),
            ),
            before,
            _typing: typing,
        };
        palette.filter("");
        self.overlays.palette = Some(palette);
        self.parts.redraw(&self.parts.finder, cx);
        cx.notify();
    }

    /// Closes the open palette with nothing picked.
    pub fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(spec) = self.leave_palette(window, cx) else {
            return;
        };
        if let Some(cancel) = spec.cancel {
            cancel(self, window, cx);
        }
        if let Some(typing) = spec.typing {
            typing(self, window, cx);
        }
    }

    fn leave_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Spec> {
        let palette = self.overlays.palette.take()?;
        palette
            .before
            .as_ref()
            .unwrap_or(&self.keys.focus)
            .focus(window, cx);
        self.parts.redraw(&self.parts.finder, cx);
        cx.notify();
        Some(palette.spec)
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(palette) = self.overlays.palette.as_ref() else {
            return;
        };
        let (Some(browse), Some(row)) = (
            palette.spec.browse.clone(),
            palette.selected.and_then(|line| palette.row(line)).cloned(),
        ) else {
            return;
        };
        browse(&row, self, window, cx);
    }

    fn step_palette(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(palette) = self.overlays.palette.as_mut() {
            palette.step(by);
        }
        self.browse(window, cx);
        self.parts.redraw(&self.parts.finder, cx);
    }

    /// Picks the row a number's key names in a numbered palette while nothing is typed.
    fn pick_numbered(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let plain = !keystroke.modifiers.modified();
        let Some(number) = keystroke.key.parse::<usize>().ok().filter(|_| plain) else {
            return;
        };
        let line = self
            .overlays
            .palette
            .as_ref()
            .and_then(|palette| palette.line_numbered(number, cx));
        if let Some(line) = line {
            cx.stop_propagation();
            self.pick(Some(line), window, cx);
        }
    }

    fn pick(&mut self, line: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self
            .overlays
            .palette
            .as_ref()
            .and_then(|palette| {
                line.filter(|&line| palette.choosable(line))
                    .and_then(|line| palette.row(line))
            })
            .cloned()
        else {
            return;
        };
        if let Some(spec) = self.leave_palette(window, cx) {
            let (pick, typing) = (spec.pick, spec.typing);
            cx.defer_in(window, move |bench, window, cx| {
                pick(&row, bench, window, cx);
                if let Some(typing) = typing {
                    typing(bench, window, cx);
                }
            });
        }
    }
}

/// The tallest list a palette shows under its search, in whole rows so none is cut through.
pub(crate) fn list_room(window: &Window, deck: bool, below: f32) -> f32 {
    let height = f32::from(window.viewport_size().height);
    let panel = match deck {
        true => 680_f32.min(height * 0.72),
        false => height * 0.62,
    };
    let row = crate::theme::dense(ROW_HEIGHT);
    let rows = ((panel - HEAD_HEIGHT - below - 1. - 2. * INSET - 2.) / row).floor();
    rows.max(1.) * row
}

pub fn overlay(
    bench: &Workbench,
    window: &Window,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let palette = bench.overlays.palette.as_ref()?;
    let t = Tokens::get(cx).clone();
    let count = palette.lines.len();
    let deck = palette.spec.deck;
    let lines_height: f32 = palette.lines.iter().map(|line| line.height()).sum();
    let viewport = window.viewport_size();
    let foot = (palette.spec.foot.clone())
        .zip(palette.selected.and_then(|line| palette.row(line)).cloned())
        .and_then(|(foot, row)| foot(&row, bench, cx));
    let below = if foot.is_some() { FOOT_HEIGHT + 1. } else { 0. };
    let list_height = lines_height.min(list_room(window, deck, below));
    let stage = palette
        .spec
        .on_stage
        .then(|| bench.stage_frame.get())
        .filter(|stage| stage.size.width > px(0.));
    let close = cx.listener(|bench: &mut Workbench, _, window, cx| bench.close_palette(window, cx));
    Some(
        div()
            .id("palette")
            .absolute()
            .map(|backdrop| match stage {
                Some(stage) => backdrop
                    .left(stage.origin.x)
                    .top(stage.origin.y)
                    .w(stage.size.width)
                    .h(stage.size.height),
                None => backdrop.inset_0(),
            })
            .flex()
            .justify_center()
            .items_start()
            .pt(viewport.height * list_picker::BACKDROP_TOP)
            .bg(theme::scrim())
            .occlude()
            .on_mouse_down(MouseButton::Left, close)
            .child(
                ui::float(cx)
                    .key_context("Palette Modal")
                    .w(px(palette.spec.width))
                    .map(|panel| match (deck, stage) {
                        (true, _) => panel
                            .max_w(viewport.width * 0.9)
                            .max_h(px(680.).min(viewport.height * 0.72)),
                        (false, Some(stage)) => panel
                            .max_w(stage.size.width - px(32.))
                            .max_h(viewport.height * 0.62),
                        (false, None) => panel
                            .max_w(viewport.width * 0.86)
                            .max_h(viewport.height * 0.62),
                    })
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .when(palette.spec.numbered, |float| {
                        float.capture_key_down(cx.listener(|bench, event, window, cx| {
                            bench.pick_numbered(event, window, cx)
                        }))
                    })
                    .on_action(
                        cx.listener(|bench, _: &Next, window, cx| {
                            bench.step_palette(1, window, cx)
                        }),
                    )
                    .on_action(cx.listener(|bench, _: &Previous, window, cx| {
                        bench.step_palette(-1, window, cx)
                    }))
                    .on_action(cx.listener(|bench, _: &PageDown, window, cx| {
                        bench.step_palette(PAGE, window, cx)
                    }))
                    .on_action(cx.listener(|bench, _: &PageUp, window, cx| {
                        bench.step_palette(-PAGE, window, cx)
                    }))
                    .on_action(cx.listener(|bench, _: &Choose, window, cx| {
                        let selected = bench
                            .overlays
                            .palette
                            .as_ref()
                            .and_then(|palette| palette.selected);
                        bench.pick(selected, window, cx);
                    }))
                    .on_action(
                        cx.listener(|bench, _: &Close, window, cx| bench.close_palette(window, cx)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(SPACE_2H)
                            .h(px(HEAD_HEIGHT))
                            .px(px(2. * INSET))
                            .border_b(crate::theme::border())
                            .border_color(t.border)
                            .child(ui::icon(Icon::Search, 15.).text_color(t.text_tertiary))
                            .child(
                                div()
                                    .flex_1()
                                    .h(crate::theme::ui_text(TEXT_XL))
                                    .flex()
                                    .items_center()
                                    .child(
                                        Input::new(&palette.input)
                                            .appearance(false)
                                            .flex_1()
                                            .p_0()
                                            .text_size(crate::theme::ui_text(TEXT_MD))
                                            .text_color(t.text_primary),
                                    ),
                            )
                            .children(palette.spec.asides.iter().enumerate().map(|(at, aside)| {
                                let press = aside.press.clone();
                                ui::IconButton::new(
                                    ("palette-aside", at),
                                    aside.icon,
                                    aside.label.clone(),
                                )
                                .on_click(
                                    cx.listener(move |bench, _, window, cx| {
                                        press(bench, window, cx)
                                    }),
                                )
                            }))
                            .children(
                                palette
                                    .spec
                                    .choice
                                    .clone()
                                    .map(|choice| mode_switch(choice, cx)),
                            ),
                    )
                    .map(|panel| {
                        if count == 0 {
                            return panel.child(
                                div()
                                    .p(px(28.))
                                    .text_center()
                                    .text_color(t.text_tertiary)
                                    .child(palette.spec.empty.clone()),
                            );
                        }
                        let bench = cx.entity();
                        panel.child(
                            list(palette.list.clone(), move |line, _, cx| {
                                div()
                                    .px(px(INSET))
                                    .child(bench.update(cx, |bench, cx| line_of(bench, line, cx)))
                                    .into_any_element()
                            })
                            .h(px(list_height + 2. * INSET))
                            .min_h_0()
                            .flex_shrink(1.)
                            .py(px(INSET)),
                        )
                    })
                    .children(foot.map(|foot| {
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .h(px(FOOT_HEIGHT))
                            .pl(px(2. * INSET))
                            .pr(px(INSET + 2.))
                            .border_t(crate::theme::border())
                            .border_color(t.border)
                            .child(foot)
                    })),
            )
            .into_any_element(),
    )
}

fn line_of(bench: &Workbench, line: usize, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let Some(palette) = bench.overlays.palette.as_ref() else {
        return div().into_any_element();
    };
    let row = match palette.lines.get(line) {
        Some(Line::Heading(place)) => {
            let group = (palette.spec.rows.get(*place))
                .and_then(|row| row.group.clone())
                .unwrap_or_default();
            return div()
                .h(px(crate::theme::dense(ROW_HEIGHT)))
                .px(SPACE_2)
                .flex()
                .items_end()
                .pb(SPACE_1)
                .child(ui::caps(&group, cx))
                .into_any_element();
        }
        Some(Line::Row(place)) => match palette.spec.rows.get(*place) {
            Some(row) => row,
            None => return div().into_any_element(),
        },
        Some(Line::Rule) => {
            return div()
                .w_full()
                .h(px(RULE_HEIGHT))
                .px(px(INSET))
                .flex()
                .items_center()
                .child(div().h(px(1.)).flex_1().bg(t.border))
                .into_any_element();
        }
        None => return div().into_any_element(),
    };
    let armed = palette.spec.choice.as_ref().is_some_and(Choice::armed_now);
    let headed = matches!(palette.lines.first(), Some(Line::Heading(_)));
    let meta: SharedString = match row.unarmed && armed {
        true => t!("opens safe").into(),
        // Under a heading that already says it.
        false if palette.spec.deck && headed && row.group.as_ref() == Some(&row.meta) => {
            SharedString::default()
        }
        false => row.meta.clone(),
    };

    let selected = palette.selected == Some(line);
    let ink = if row.disabled {
        t.text_tertiary
    } else if selected {
        t.text_primary
    } else {
        t.text_secondary
    };
    let drawn =
        div()
            .id(("palette-line", line))
            .w_full()
            .flex()
            .items_center()
            .gap(SPACE_2H)
            .h(px(crate::theme::dense(ROW_HEIGHT)))
            .px(SPACE_2)
            .rounded(theme::radius_2())
            .text_size(crate::theme::ui_text(TEXT_SM))
            .text_color(ink)
            .when(selected, |element| element.bg(t.surface_chosen))
            .when(!row.disabled, |element| {
                element
                    .on_mouse_move(cx.listener(move |bench, _, window, cx| {
                        let Some(palette) = bench
                            .overlays
                            .palette
                            .as_mut()
                            .filter(|palette| palette.selected != Some(line))
                        else {
                            return;
                        };
                        palette.selected = Some(line);
                        bench.browse(window, cx);
                        bench.parts.redraw(&bench.parts.finder, cx);
                    }))
                    .clicks(
                        cx.listener(move |bench, _, window, cx| bench.pick(Some(line), window, cx)),
                    )
            })
            .when(palette.numbering(cx), |element| {
                element.child(
                    div().w(px(NUMBER_WIDTH)).flex_none().children(
                        palette
                            .number_of(line, cx)
                            .map(|number| ui::kbd(number.to_string(), cx)),
                    ),
                )
            })
            .when_some(row.mark.clone(), |element, mark| {
                element.child(div().w(px(16.)).flex_none().flex().justify_center().child(
                    match mark {
                        Mark::Icon(glyph) => ui::picture(glyph, 14., t.text_tertiary),
                        Mark::Place(glyph) => ui::picture(glyph, 14., t.live),
                        Mark::Project(mark) => mark.draw(14., cx),
                        Mark::Agent(provider) => ui::mark(&provider, 14., cx),
                        Mark::Open(agent) => agent.mark(14., cx),
                    },
                ))
            })
            .child(div().flex_grow(1.).min_w_0().truncate().child(ui::found(
                row.title.clone(),
                &palette.input.read(cx).value(),
                cx,
            )))
            .when_some(row.handle.clone(), |element, handle| {
                element.child(ui::meta(handle, cx).flex_none())
            })
            .when_some(row.tone, |element, tone| element.child(ui::dot(tone, cx)))
            .map(
                |element| match ui::turn_mark(&row.key, row.state.as_ref()) {
                    Some(state) => element.child(div().flex_none().child(state)),
                    None if meta.is_empty() => element,
                    None if palette.spec.deck => element.child(
                        ui::text(meta.to_uppercase(), TEXT_3XS, FontWeight::SEMIBOLD)
                            .letter_spacing(0.08)
                            .text_color(t.text_tertiary)
                            .flex_none(),
                    ),
                    None if row.meta_is_path => {
                        element.child(ui::mono(meta, TEXT_3XS_H, cx).flex_none())
                    }
                    None => element.child(
                        ui::meta(meta, cx)
                            .min_w_0()
                            .when(row.tone.is_some(), |state| state.min_w(px(STATE_WIDTH)))
                            .when(selected && row.also_does.is_some(), |meta| meta.opacity(0.))
                            .truncate()
                            .flex_shrink(META_GIVES_WAY),
                    ),
                },
            )
            .when_some(row.keys.clone(), |element, keys| {
                element.child(match palette.spec.deck {
                    true => ui::keycap(keys, cx)
                        .min_w(px(40.))
                        .when(selected, |keycap| keycap.text_color(t.text_primary)),
                    false => ui::kbd(keys, cx).flex_none().pl(SPACE_1H),
                })
            });
    let Some(also) = row.also_does.clone() else {
        return drawn.into_any_element();
    };
    let menu = also.menu(cx);
    let more = ui::IconButton::new(("palette-more", line), Icon::More, t!("More"));
    drawn
        .relative()
        .child(
            div()
                .id(("palette-more-room", line))
                .absolute()
                .top_0()
                .bottom_0()
                .right(SPACE_1)
                .flex()
                .items_center()
                .when(!selected, |room| room.opacity(0.))
                .clicks_keep_cursor(|_, _, cx| cx.stop_propagation())
                .child(ui::menu_button(
                    ("palette-more-menu", line),
                    Anchor::TopRight,
                    more,
                    menu.clone(),
                )),
        )
        .context_menu(ui::menu(menu))
        .into_any_element()
}

impl AlsoDoes {
    fn menu(
        self,
        cx: &mut Context<Workbench>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + Clone + 'static
    {
        let bench = cx.entity().downgrade();
        move |popup, _, _| {
            let (bench, work) = (bench.clone(), self.work.clone());
            popup.item(
                PopupMenuItem::new(self.label.clone())
                    .icon(self.icon)
                    .on_click(move |_, window, cx| {
                        let _ = bench.update(cx, |bench, cx| {
                            bench.close_palette(window, cx);
                            work(bench);
                        });
                    }),
            )
        }
    }
}

/// The choice beside the field as main's safety switch draws it: a sunken box of tracked mono
/// capitals, the chosen one raised, the armed one in the rainbow while chosen.
fn mode_switch(choice: Choice, cx: &mut Context<Workbench>) -> impl IntoElement {
    let t = Tokens::get(cx).clone();
    let picked = choice.chosen.get();
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(SPACE_0)
        .p(SPACE_0)
        .border(crate::theme::border())
        .border_color(t.border)
        .rounded(theme::radius_2())
        .bg(Hsla {
            a: t.surface_sunken.a * 0.46,
            ..t.surface_sunken
        })
        .children(
            choice
                .options
                .iter()
                .enumerate()
                .map(|(at, (glyph, word))| {
                    let on = at == picked;
                    let armed = on && choice.armed == Some(at);
                    let chosen = choice.chosen.clone();
                    let ink = if on { t.text_primary } else { t.text_secondary };
                    div()
                        .id(("palette-choice", at))
                        .h(px(23.))
                        .px(SPACE_2H)
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .rounded(theme::radius_2())
                        .text_color(ink)
                        .when(on, |option| {
                            option
                                .bg(t.surface_raised)
                                .border(crate::theme::border())
                                .border_color(t.border)
                        })
                        .when(!on, |option| {
                            option.hover(move |style| style.text_color(t.text_primary))
                        })
                        .clicks(cx.listener(move |bench, _, window, cx| {
                            chosen.set(at);
                            if let Some(palette) = &bench.overlays.palette {
                                let input = palette.input.clone();
                                input.update(cx, |input, cx| input.focus(window, cx));
                            }
                            bench.parts.redraw(&bench.parts.finder, cx);
                        }))
                        .child(ui::icon(*glyph, 12.).text_color(if armed { t.accent } else { ink }))
                        .child(
                            match armed {
                                true => ui::rainbow(&word.to_uppercase(), 10., cx),
                                false => {
                                    ui::text(word.to_uppercase(), TEXT_3XS, FontWeight::SEMIBOLD)
                                        .letter_spacing(0.08)
                                }
                            }
                            .font_family(theme::mono_font()),
                        )
                }),
        )
}
