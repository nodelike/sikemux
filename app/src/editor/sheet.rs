//! A delimited text file drawn as a table whose cells edit the file's text, or a workbook's
//! sheet drawn as a read-only one. The table chooses one cell, column or row; a drag, a
//! shift-click or shift with an arrow reaches from the chosen cell over a block of them.

mod delimited;
mod export;
mod format;
mod grid;
mod workbook;

use std::borrow::Cow;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::table::{
    Column, DataTable, TableDelegate, TableEvent, TableSelection, TableState,
};
use gpui_kit::component::theme::Theme as KitTheme;
use gpui_kit::component::{h_flex, FocusableExt, Sizable, Size};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    actions, div, px, AnyElement, App, AppContext, ClipboardItem, Context, Div, Edges, Entity,
    Focusable, FontWeight, InteractiveElement, IntoElement, KeyBinding, MouseButton,
    MouseDownEvent, MouseMoveEvent, ParentElement, Pixels, SharedString, Stateful, Styled,
    Subscription, Task, Window,
};

use crate::theme::{self, Tokens, TEXT_2XS_H, TEXT_3XS_H, TEXT_XS};
pub(crate) use delimited::Edit;
pub(crate) use grid::Grid;
use grid::{Look, Row, RowKind};

actions!(
    sheet,
    [
        CopyCells,
        EditCell,
        CancelCell,
        CommitRight,
        CommitLeft,
        FindInSheet,
        ReachUp,
        ReachDown,
        ReachLeft,
        ReachRight
    ]
);

const CONTEXT: &str = "SheetTable";
const CELL_CONTEXT: &str = "SheetCell";
const NARROWEST: f32 = 48.;
const WIDEST: f32 = 320.;
const ROW_HEIGHT: f32 = 24.;
const HEADER_HEIGHT: f32 = 20.;
/// The room between a cell's edge and its text.
const CELL_INSET: f32 = 10.;
/// How far a step of a workbook's indent sets a cell's text in.
const INDENT: f32 = 12.;
/// The room the table keeps at the right of a column's header for its sort mark.
const HEADER_END: f32 = 8.;

pub fn install(cx: &mut App) {
    let (copy, find) = if cfg!(target_os = "macos") {
        ("cmd-c", "cmd-f")
    } else {
        ("ctrl-c", "ctrl-f")
    };
    let cell = Some("SheetCell > Input");
    cx.bind_keys([
        KeyBinding::new(copy, CopyCells, Some(CONTEXT)),
        KeyBinding::new(find, FindInSheet, Some(CONTEXT)),
        KeyBinding::new("enter", EditCell, Some(CONTEXT)),
        KeyBinding::new("shift-up", ReachUp, Some(CONTEXT)),
        KeyBinding::new("shift-down", ReachDown, Some(CONTEXT)),
        KeyBinding::new("shift-left", ReachLeft, Some(CONTEXT)),
        KeyBinding::new("shift-right", ReachRight, Some(CONTEXT)),
        KeyBinding::new("escape", CancelCell, cell),
        KeyBinding::new("tab", CommitRight, cell),
        KeyBinding::new("shift-tab", CommitLeft, cell),
    ]);
}

fn extension(path: &Path) -> String {
    (path.extension())
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

/// Puts a cell's change into the file's text, and gives back the text it makes; none when
/// the text moved on from what the table was read from.
pub(crate) type Writes = Rc<dyn Fn(&Edit, &mut Window, &mut App) -> Option<String>>;

#[derive(Default)]
pub(crate) struct Sheet {
    grid: Option<Arc<Grid>>,
    reading: Option<Task<()>>,
    generation: u64,
    book: Option<Book>,
    writes: Option<Writes>,
    editing: Option<Editing>,
    /// A written cell's text, drawn until the file is read again with it.
    written: Option<(usize, usize, String)>,
    /// Whether the grid is older than the file's text, which is being read again.
    stale: bool,
    /// The cell asked to be edited while the grid was stale, edited once it is read.
    waiting: Option<(usize, usize)>,
    /// The cells chosen, kept here since a cell is drawn without the table at hand.
    block: Option<Block>,
    /// The table's chosen cell and the cell the chosen block reaches to from it.
    reach: Option<(Place, Place)>,
    /// The cell a drag began on, while the button is held.
    dragging: Option<Place>,
    find: Option<Find>,
    /// The chosen block's sum and count, kept while neither it nor the grid changes.
    sums: Cell<Option<(Block, Sums)>>,
}

/// A cell of the table: its row, and its column counted from the row numbers' as 0.
type Place = (usize, usize);

/// The cells chosen, both ends counted in; the columns never take in the row numbers'.
#[derive(Clone, Copy, PartialEq)]
struct Block {
    rows: (usize, usize),
    columns: (usize, usize),
    /// The table's chosen cell, which the block reaches from; none for a whole column.
    from: Option<Place>,
}

impl Block {
    fn holds_row(&self, row: usize) -> bool {
        (self.rows.0..=self.rows.1).contains(&row)
    }

    fn holds_column(&self, column: usize) -> bool {
        (self.columns.0..=self.columns.1).contains(&column)
    }

    fn is_one_cell(&self) -> bool {
        self.rows.0 == self.rows.1 && self.columns.0 == self.columns.1
    }

    /// Whether the block is whole rows, chosen from their numbers.
    fn is_rows(&self) -> bool {
        self.from.is_some_and(|(_, column)| column == 0)
    }
}

/// What the chosen cells add up to.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Sums {
    pub sum: f64,
    /// How many of the cells hold a number.
    pub count: usize,
}

/// What the formula bar says of the chosen cells.
pub(crate) struct Chosen {
    /// The cells as a sheet names them: `B3`, `B3:D9`, `C:C`, `5:5`.
    pub name: String,
    /// What the cell a range was started from holds.
    pub holds: Holds,
}

pub(crate) enum Holds {
    /// What the cell is worked out from, with its leading `=`.
    Formula(String),
    Value(String),
    Nothing,
    /// Whole rows or columns, which have no one cell to show.
    Many,
}

struct Find {
    input: Entity<InputState>,
    /// The cells found, each as its row and its column in the grid, in reading order.
    hits: Vec<(u32, u32)>,
    /// Which of the cells found was stepped to last.
    at: Option<usize>,
    looking: Option<Task<()>>,
    _events: Subscription,
}

struct Editing {
    row: usize,
    column: usize,
    input: Entity<InputState>,
    _events: Subscription,
}

/// Where the chosen cell moves once an edit is kept.
#[derive(Clone, Copy)]
enum Step {
    Stay,
    Down,
    Right,
    Left,
}

/// The workbook a table shows one sheet of.
struct Book {
    open: workbook::Workbook,
    names: Vec<String>,
    shown: usize,
}

pub(crate) fn table(window: &mut Window, cx: &mut App) -> Entity<TableState<Sheet>> {
    let table = cx.new(|cx| {
        TableState::new(Sheet::default(), window, cx)
            .cell_selectable(true)
            .row_selectable(false)
            .row_header(false)
            .col_movable(false)
            .sortable(false)
    });
    cx.subscribe(&table, |table, event: &TableEvent, cx| {
        let moved = matches!(
            event,
            TableEvent::SelectCell(..)
                | TableEvent::SelectColumn(_)
                | TableEvent::SelectRow(_)
                | TableEvent::ClearSelection
        );
        if moved {
            table.update(cx, |table, cx| {
                chosen_moved(table, cx);
                cx.notify();
            });
        }
    })
    .detach();
    table
}

/// Works out the chosen block again after the table's own choice or its reach moved.
fn chosen_moved(table: &mut TableState<Sheet>, cx: &App) {
    let selection = table.selection();
    let rows = table.delegate().rows_count(cx);
    let last_column = table.delegate().columns_count(cx).saturating_sub(1).max(1);
    let sheet = table.delegate_mut();
    let from = match selection {
        TableSelection::Cell(row, column) => Some((row, column)),
        _ => None,
    };
    if (sheet.reach).is_some_and(|(anchor, _)| Some(anchor) != from) {
        sheet.reach = None;
    }
    sheet.block = match selection {
        TableSelection::None => None,
        TableSelection::Row(row) => Some(Block {
            rows: (row, row),
            columns: (1, last_column),
            from: None,
        }),
        TableSelection::Column(column) => rows.checked_sub(1).map(|last| Block {
            rows: (0, last),
            columns: (column, column),
            from: None,
        }),
        TableSelection::Cell(row, column) => {
            let (far_row, far_column) = sheet.reach.map_or((row, column), |(_, far)| far);
            let columns = match column {
                0 => (1, last_column),
                column => (column.min(far_column).max(1), column.max(far_column)),
            };
            Some(Block {
                rows: (row.min(far_row), row.max(far_row)),
                columns,
                from,
            })
        }
    };
}

/// Chooses the cell pressed, or with shift reaches to it from the chosen one, and starts
/// a drag from it.
fn press(
    table: &mut TableState<Sheet>,
    place: Place,
    event: &MouseDownEvent,
    window: &mut Window,
    cx: &mut Context<TableState<Sheet>>,
) {
    if let Some(from) = table.selected_cell().filter(|_| event.modifiers.shift) {
        table.delegate_mut().reach = Some((from, place));
        table.focus_handle(cx).focus(window, cx);
        cx.stop_propagation();
    } else {
        table.delegate_mut().dragging = Some(place);
        table.set_selected_cell(place.0, place.1, cx);
    }
    chosen_moved(table, cx);
    cx.notify();
}

/// Reaches from the cell a drag began on to the one the pointer is over.
fn drag(
    table: &mut TableState<Sheet>,
    place: Place,
    event: &MouseMoveEvent,
    cx: &mut Context<TableState<Sheet>>,
) {
    let Some(from) = table.delegate().dragging else {
        return;
    };
    if event.pressed_button != Some(MouseButton::Left) {
        table.delegate_mut().dragging = None;
        return;
    }
    let reach = (place != from).then_some((from, place));
    if table.delegate().reach == reach {
        return;
    }
    if table.selected_cell() != Some(from) {
        table.set_selected_cell(from.0, from.1, cx);
    }
    table.delegate_mut().reach = reach;
    chosen_moved(table, cx);
    cx.notify();
}

/// Moves the far end of the chosen block by a row or a column, as shift with an arrow does.
fn reach_by(
    table: &mut TableState<Sheet>,
    rows: isize,
    columns: isize,
    cx: &mut Context<TableState<Sheet>>,
) {
    let Some(from) = table.selected_cell() else {
        return;
    };
    let (last_row, last_column) = (
        table.delegate().rows_count(cx).saturating_sub(1),
        table.delegate().columns_count(cx).saturating_sub(1),
    );
    let (row, column) = (table.delegate().reach).map_or(from, |(_, far)| far);
    let far = (
        row.saturating_add_signed(rows).min(last_row),
        column
            .saturating_add_signed(columns)
            .clamp(1, last_column.max(1)),
    );
    table.delegate_mut().reach = (far != from).then_some((from, far));
    table.scroll_to_row(far.0, cx);
    table.scroll_to_col(far.1, cx);
    chosen_moved(table, cx);
    cx.notify();
}

/// Reads the delimited `text` away from the window and shows it in `table` once read.
pub(crate) fn show_text(
    table: &Entity<TableState<Sheet>>,
    path: &Path,
    text: String,
    cx: &mut App,
) {
    let extension = extension(path);
    let read = cx.background_spawn(async move {
        let delimiter = delimited::delimiter(&extension, &text);
        delimited::parse(text, delimiter, None)
    });
    show(table, read, cx);
}

/// Shows the grid `read` makes in `table` once it is made, in place of any read before it.
/// A cell being edited is dropped, since the rows it was counted among may have moved.
pub(crate) fn show(table: &Entity<TableState<Sheet>>, read: Task<Grid>, cx: &mut App) {
    table.update(cx, |table, cx| {
        let sheet = table.delegate_mut();
        sheet.generation = sheet.generation.wrapping_add(1);
        let generation = sheet.generation;
        sheet.editing = None;
        sheet.waiting = None;
        sheet.stale = true;
        let reading = cx.spawn(async move |table, cx| {
            let grid = read.await;
            let _ = table.update(cx, |table, cx| {
                if table.delegate().generation != generation {
                    return;
                }
                landed(table, grid, cx);
            });
        });
        table.delegate_mut().reading = Some(reading);
        cx.notify();
    });
}

/// Reads the file again after the table wrote a cell into it, then edits the cell asked
/// for meanwhile.
fn reread(
    table: &mut TableState<Sheet>,
    read: Task<Grid>,
    window: &mut Window,
    cx: &mut Context<TableState<Sheet>>,
) {
    let sheet = table.delegate_mut();
    sheet.generation = sheet.generation.wrapping_add(1);
    let generation = sheet.generation;
    sheet.stale = true;
    let reading = cx.spawn_in(window, async move |table, cx| {
        let grid = read.await;
        let _ = table.update_in(cx, |table, window, cx| {
            if table.delegate().generation != generation {
                return;
            }
            landed(table, grid, cx);
            if let Some((row, column)) = table.delegate_mut().waiting.take() {
                edit(table, row, column, window, cx);
            }
        });
    });
    table.delegate_mut().reading = Some(reading);
}

fn landed(table: &mut TableState<Sheet>, grid: Grid, cx: &mut Context<TableState<Sheet>>) {
    let sheet = table.delegate_mut();
    sheet.written = None;
    sheet.stale = false;
    set_grid(table, Some(grid), cx);
    cx.notify();
}

/// Draws `grid` in place of the one before, which what was chosen and found was counted in.
fn set_grid(
    table: &mut TableState<Sheet>,
    grid: Option<Grid>,
    cx: &mut Context<TableState<Sheet>>,
) {
    let sheet = table.delegate_mut();
    sheet.grid = grid.map(Arc::new);
    sheet.sums.set(None);
    table.refresh(cx);
    clear_out_of_bounds(table, cx);
    let sheet = table.delegate();
    let starts = sheet.book.is_some()
        && sheet.rows_count(cx) > 0
        && sheet.columns_count(cx) > 1
        && matches!(table.selection(), TableSelection::None);
    if starts {
        table.set_selected_cell(0, 1, cx);
    }
    chosen_moved(table, cx);
    look_for(table, cx);
}

fn clear_out_of_bounds(table: &mut TableState<Sheet>, cx: &mut Context<TableState<Sheet>>) {
    let (rows, columns) = (
        table.delegate().rows_count(cx),
        table.delegate().columns_count(cx),
    );
    let out = match table.selection() {
        TableSelection::None => false,
        TableSelection::Row(row) => row >= rows,
        TableSelection::Column(column) => column >= columns,
        TableSelection::Cell(row, column) => row >= rows || column >= columns,
    };
    if out {
        table.clear_selection(cx);
    }
}

/// Lets the table's cells be edited, each change put into the file's text by `writes`.
pub(crate) fn set_writes(table: &Entity<TableState<Sheet>>, writes: Writes, cx: &mut App) {
    table.update(cx, |table, _| table.delegate_mut().writes = Some(writes));
}

/// Starts editing the cell, and says whether it can be: comments, line numbers, a workbook's
/// cells and a cell over several lines are edited as the file's text instead.
pub(crate) fn edit(
    table: &mut TableState<Sheet>,
    row: usize,
    column: usize,
    window: &mut Window,
    cx: &mut Context<TableState<Sheet>>,
) -> bool {
    let editing = table.delegate().editing.as_ref();
    match editing.map(|editing| (editing.row, editing.column)) {
        Some(cell) if cell == (row, column) => return true,
        Some(_) => {
            keep(table, Step::Stay, window, cx);
        }
        None => {}
    }
    let sheet = table.delegate_mut();
    if sheet.stale && sheet.writes.is_some() {
        sheet.waiting = Some((row, column));
        return true;
    }
    let Some(text) = table.delegate().editable(row, column) else {
        return false;
    };
    let input = cx.new(|cx| InputState::new(window, cx).default_value(text.clone()));
    input.update(cx, |input, cx| {
        input.focus(window, cx);
        input.set_selected_range(0..text.len(), cx);
    });
    let events = cx.subscribe_in(&input, window, |table, _, event, window, cx| match event {
        InputEvent::PressEnter { .. } => {
            keep(table, Step::Down, window, cx);
        }
        InputEvent::Blur => {
            keep(table, Step::Stay, window, cx);
        }
        _ => {}
    });
    table.delegate_mut().editing = Some(Editing {
        row,
        column,
        input,
        _events: events,
    });
    table.set_selected_cell(row, column, cx);
    cx.notify();
    true
}

/// Puts the edited cell's text into the file and reads the file again, then moves on by
/// `step`; says whether the file changed.
fn keep(
    table: &mut TableState<Sheet>,
    step: Step,
    window: &mut Window,
    cx: &mut Context<TableState<Sheet>>,
) -> bool {
    let Some(editing) = table.delegate_mut().editing.take() else {
        return false;
    };
    let value = editing.input.read(cx).value().to_string();
    let read = table
        .delegate_mut()
        .write(editing.row, editing.column, value, window, cx);
    let written = read.is_some();
    if let Some(read) = read {
        let read = cx.background_spawn(read);
        reread(table, read, window, cx);
    }
    let (row, column) = (editing.row, editing.column);
    let moved = match step {
        Step::Stay => None,
        Step::Down => Some((row + 1, column)),
        Step::Right => Some((row, column + 1)),
        Step::Left => Some((row, column.saturating_sub(1))),
    };
    if let Some((row, column)) = moved {
        let (rows, columns) = (
            table.delegate().rows_count(cx),
            table.delegate().columns_count(cx),
        );
        if row < rows && (1..columns).contains(&column) {
            table.set_selected_cell(row, column, cx);
        }
        table.focus_handle(cx).focus(window, cx);
    }
    cx.notify();
    written
}

pub(crate) fn has_unsaved_edit(table: &TableState<Sheet>, cx: &App) -> bool {
    let sheet = table.delegate();
    let Some(editing) = &sheet.editing else {
        return false;
    };
    let value = editing.input.read(cx).value();
    sheet
        .text_of(editing.row, editing.column)
        .unwrap_or_default()
        != value.as_str()
}

/// Keeps the change to the cell being edited, as when saving; says whether the file changed.
pub(crate) fn commit(table: &Entity<TableState<Sheet>>, window: &mut Window, cx: &mut App) -> bool {
    table.update(cx, |table, cx| {
        if table.delegate().editing.is_none() {
            return false;
        }
        let written = keep(table, Step::Stay, window, cx);
        table.focus_handle(cx).focus(window, cx);
        written
    })
}

fn cancel(table: &mut TableState<Sheet>, window: &mut Window, cx: &mut Context<TableState<Sheet>>) {
    if table.delegate_mut().editing.take().is_some() {
        table.focus_handle(cx).focus(window, cx);
        cx.notify();
    }
}

/// Reads the workbook at `path` away from the window and shows the sheet shown before, or its
/// first; the task fails with why when the workbook cannot be read.
pub(crate) fn show_book(
    table: &Entity<TableState<Sheet>>,
    path: PathBuf,
    cx: &mut App,
) -> Task<Result<(), String>> {
    let (shown, generation) = table.update(cx, |table, _| {
        let sheet = table.delegate_mut();
        sheet.generation = sheet.generation.wrapping_add(1);
        sheet.reading = None;
        let shown = sheet.book.as_ref().map_or(0, |book| book.shown);
        (shown, sheet.generation)
    });
    let open = cx.background_spawn(async move { workbook::open(&path, shown) });
    let weak = table.downgrade();
    cx.spawn(async move |cx| {
        let opened = open.await;
        weak.update(cx, |table, cx| {
            if table.delegate().generation != generation {
                return Ok(());
            }
            let opened = opened?;
            let sheet = table.delegate_mut();
            sheet.reading = None;
            sheet.book = Some(Book {
                open: opened.book,
                names: opened.names,
                shown: opened.shown,
            });
            set_grid(table, Some(opened.grid), cx);
            cx.notify();
            Ok(())
        })
        .map_err(|error| error.to_string())?
    })
}

pub(crate) fn show_sheet(table: &Entity<TableState<Sheet>>, ix: usize, cx: &mut App) {
    let picked = table.update(cx, |table, cx| {
        let sheet = table.delegate_mut();
        let book = sheet.book.as_mut().filter(|book| book.shown != ix)?;
        let name = book.names.get(ix)?.clone();
        book.shown = ix;
        let open = book.open.clone();
        sheet.generation = sheet.generation.wrapping_add(1);
        table.clear_selection(cx);
        set_grid(table, None, cx);
        cx.notify();
        Some((open, name))
    });
    if let Some((open, name)) = picked {
        let read = cx.background_spawn(async move {
            workbook::sheet(&open, &name).unwrap_or_else(|error| {
                workbook::note(t!("This sheet can't be read: {error}", error = error))
            })
        });
        show(table, read, cx);
    }
}

pub(crate) fn sheets(table: &TableState<Sheet>) -> Option<(&[String], usize)> {
    let book = table.delegate().book.as_ref()?;
    Some((&book.names, book.shown))
}

/// How many rows and columns the shown sheet has.
pub(crate) fn size(table: &TableState<Sheet>) -> Option<(usize, usize)> {
    let grid = table.delegate().grid.as_ref()?;
    Some((grid.rows_len(), grid.columns))
}

/// What the formula bar says of the chosen cells.
pub(crate) fn chosen(table: &TableState<Sheet>) -> Option<Chosen> {
    let sheet = table.delegate();
    let (block, grid) = (sheet.block?, sheet.grid.as_ref()?);
    let line = |row: usize| grid.row(row).map_or(row + 1, |row| row.line as usize + 1);
    let column = |column: usize| letter(grid.first_column + column - 1);
    let first = format!("{}{}", column(block.columns.0), line(block.rows.0));
    let name = match block.from {
        None => format!("{0}:{0}", column(block.columns.0)),
        Some(_) if block.is_rows() => format!("{}:{}", line(block.rows.0), line(block.rows.1)),
        Some(_) if block.is_one_cell() => first,
        Some(_) => format!("{first}:{}{}", column(block.columns.1), line(block.rows.1)),
    };
    let cell = block.from.filter(|_| !block.is_rows());
    let holds = match cell.and_then(|(row, column)| Some((grid.row(row)?, column - 1))) {
        None => Holds::Many,
        Some((row, column)) => match (grid.formula(row, column), grid.text_of(row, column)) {
            (Some(formula), _) => Holds::Formula(format!("={formula}")),
            (None, Some(text)) if !text.is_empty() => Holds::Value(match grid.look(row, column) {
                look if look.has(Look::NUMBER) => (grid.value(row, column))
                    .map_or_else(|| text.into_owned(), |number| number.to_string()),
                _ => text.into_owned(),
            }),
            _ => Holds::Nothing,
        },
    };
    Some(Chosen { name, holds })
}

/// What the chosen cells add up to, when more than one of them holds a number.
pub(crate) fn sums(table: &TableState<Sheet>) -> Option<Sums> {
    let sheet = table.delegate();
    let (block, grid) = (sheet.block?, sheet.grid.as_ref()?);
    let sums = match sheet.sums.get() {
        Some((of, sums)) if of == block => sums,
        _ => {
            let mut sums = Sums { sum: 0., count: 0 };
            for row in (block.rows.0..=block.rows.1).filter_map(|row| grid.row(row)) {
                if !matches!(row.kind, RowKind::Cells) {
                    continue;
                }
                let columns = block.columns.0 - 1..block.columns.1.min(row.count as usize);
                for number in columns.filter_map(|column| grid.value(row, column)) {
                    sums.sum += number;
                    sums.count += 1;
                }
            }
            sheet.sums.set(Some((block, sums)));
            sums
        }
    };
    Some(sums).filter(|sums| sums.count > 1)
}

/// A sum or an average as the status bar writes it: commas between thousands, and no more
/// than two places after the point.
pub(crate) fn tidy(number: f64) -> String {
    let mut text = String::new();
    format::number(&mut text, number, "#,##0.##");
    text
}

/// The shown sheet as a Markdown table.
pub(crate) fn as_markdown(table: &TableState<Sheet>) -> Option<String> {
    table.delegate().grid.as_deref().map(export::markdown)
}

/// The shown sheet as comma separated text.
pub(crate) fn as_csv(table: &TableState<Sheet>) -> Option<String> {
    table.delegate().grid.as_deref().map(export::csv)
}

/// Opens the field that finds text in the sheet, or goes back to it when it is open.
pub(crate) fn open_find(table: &Entity<TableState<Sheet>>, window: &mut Window, cx: &mut App) {
    table.update(cx, |table, cx| {
        if let Some(find) = &table.delegate().find {
            let all = 0..find.input.read(cx).value().len();
            find.input.update(cx, |input, cx| {
                input.focus(window, cx);
                input.set_selected_range(all, cx);
            });
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Find in sheet")));
        input.update(cx, |input, cx| input.focus(window, cx));
        let events = cx.subscribe_in(
            &input,
            window,
            |table, input, event, window, cx| match event {
                InputEvent::Change => look_for(table, cx),
                InputEvent::Blur if input.read(cx).value().is_empty() => {
                    shut_find(table, window, cx)
                }
                _ => {}
            },
        );
        table.delegate_mut().find = Some(Find {
            input,
            hits: Vec::new(),
            at: None,
            looking: None,
            _events: events,
        });
        cx.notify();
    });
}

pub(crate) fn close_find(table: &Entity<TableState<Sheet>>, window: &mut Window, cx: &mut App) {
    table.update(cx, |table, cx| {
        shut_find(table, window, cx);
        table.focus_handle(cx).focus(window, cx);
    });
}

fn shut_find(table: &mut TableState<Sheet>, _: &mut Window, cx: &mut Context<TableState<Sheet>>) {
    table.delegate_mut().find = None;
    cx.notify();
}

/// Chooses the next cell found, or with `forward` false the one before.
pub(crate) fn step_find(table: &Entity<TableState<Sheet>>, forward: bool, cx: &mut App) {
    table.update(cx, |table, cx| {
        let Some(find) = table.delegate_mut().find.as_mut() else {
            return;
        };
        let count = find.hits.len();
        if count == 0 {
            return;
        }
        let at = match (find.at, forward) {
            (None, true) => 0,
            (None, false) => count - 1,
            (Some(at), true) => (at + 1) % count,
            (Some(at), false) => (at + count - 1) % count,
        };
        find.at = Some(at);
        if let Some(&(row, column)) = find.hits.get(at) {
            table.set_selected_cell(row as usize, column as usize + 1, cx);
            chosen_moved(table, cx);
        }
        cx.notify();
    });
}

/// The open find field's text, and how many cells it found.
pub(crate) fn finding(
    table: &TableState<Sheet>,
    cx: &App,
) -> Option<(Entity<InputState>, SharedString)> {
    let find = table.delegate().find.as_ref()?;
    let found = match (find.at, find.hits.len()) {
        (_, 0) if find.input.read(cx).value().is_empty() || find.looking.is_some() => {
            SharedString::default()
        }
        (_, 0) => t!("No matches").into(),
        (Some(at), count) => t!("{at} of {count}", at = at + 1, count = count).into(),
        (None, 1) => t!("1 match").into(),
        (None, count) => t!("{count} matches", count = count).into(),
    };
    Some((find.input.clone(), found))
}

/// Finds the open find field's text in the grid, away from the window.
fn look_for(table: &mut TableState<Sheet>, cx: &mut Context<TableState<Sheet>>) {
    let sheet = table.delegate_mut();
    let Some(find) = sheet.find.as_mut() else {
        return;
    };
    let query = find.input.read(cx).value().to_string();
    find.at = None;
    find.hits.clear();
    find.looking = (sheet.grid.clone())
        .filter(|_| !query.is_empty())
        .map(|grid| {
            let found = cx.background_spawn(async move { grid.find(&query) });
            cx.spawn(async move |table, cx| {
                let hits = found.await;
                let _ = table.update(cx, |table, cx| {
                    if let Some(find) = table.delegate_mut().find.as_mut() {
                        find.hits = hits;
                        find.looking = None;
                        cx.notify();
                    }
                });
            })
        });
    cx.notify();
}

pub(crate) fn view(table: &Entity<TableState<Sheet>>) -> AnyElement {
    let copied = table.clone();
    let edited = table.clone();
    let reach = |rows: isize, columns: isize| {
        let table = table.clone();
        move |_: &mut Window, cx: &mut App| {
            table.update(cx, |table, cx| reach_by(table, rows, columns, cx))
        }
    };
    let (up, down, left, right) = (reach(-1, 0), reach(1, 0), reach(0, -1), reach(0, 1));
    div()
        .key_context(CONTEXT)
        .flex_1()
        .min_h_0()
        .font_family(theme::ui_font())
        .text_size(theme::ui_text(TEXT_XS))
        .on_action(move |_: &CopyCells, _, cx| {
            if let Some(text) = copied.read(cx).delegate().selected_text() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        })
        .on_action(move |_: &EditCell, _, cx| {
            edited.update(cx, |table, cx| {
                if let (None, Some((row, column))) =
                    (&table.delegate().editing, table.selected_cell())
                {
                    cx.emit(TableEvent::DoubleClickedCell(row, column));
                }
            })
        })
        .on_action(move |_: &ReachUp, window, cx| up(window, cx))
        .on_action(move |_: &ReachDown, window, cx| down(window, cx))
        .on_action(move |_: &ReachLeft, window, cx| left(window, cx))
        .on_action(move |_: &ReachRight, window, cx| right(window, cx))
        .child(
            DataTable::new(table)
                .bordered(false)
                .stripe(false)
                .focus_ring(false)
                .with_size(Size::Size(px(ROW_HEIGHT)))
                .header_row_height(px(HEADER_HEIGHT)),
        )
        .into_any_element()
}

/// The line and character in the file where the table's cell starts, both counted from 0.
pub(crate) fn place(
    table: &TableState<Sheet>,
    row: usize,
    column: usize,
) -> Option<(u32, Option<u32>)> {
    let grid = table.delegate().grid.as_ref()?;
    let row = grid.row(row)?;
    Some(match column {
        0 => (row.line, None),
        column => grid.place(row, column - 1),
    })
}

/// The name of the `ix`th column, counted from 0, as spreadsheets letter them: A to Z, then AA.
fn letter(mut ix: usize) -> String {
    let mut letters = Vec::new();
    loop {
        letters.push(b'A' + (ix % 26) as u8);
        if ix < 26 {
            break;
        }
        ix = ix / 26 - 1;
    }
    letters.reverse();
    String::from_utf8(letters).unwrap_or_default()
}

impl Sheet {
    fn grid_row(&self, row_ix: usize) -> Option<(&Grid, Row)> {
        let grid = self.grid.as_ref()?;
        Some((grid, grid.row(row_ix)?))
    }

    fn text_of(&self, row_ix: usize, col_ix: usize) -> Option<Cow<'_, str>> {
        let (grid, row) = self.grid_row(row_ix)?;
        match (col_ix, row.kind) {
            (0, _) => Some(Cow::Owned((row.line + 1).to_string())),
            (1, RowKind::Comment) => Some(Cow::Borrowed(grid.comment(row))),
            (_, RowKind::Comment | RowKind::Blank) => None,
            (column, _) => grid.text_of(row, column - 1),
        }
    }

    /// The cell's text to edit, when it can be edited in the table.
    fn editable(&self, row_ix: usize, col_ix: usize) -> Option<String> {
        let (grid, row) = self.grid_row(row_ix)?;
        let editable = self.writes.is_some()
            && grid.delimiter.is_some()
            && col_ix > 0
            && matches!(row.kind, RowKind::Cells | RowKind::Names);
        let text = editable.then(|| grid.text_of(row, col_ix - 1).unwrap_or_default())?;
        (!text.contains('\n')).then(|| text.into_owned())
    }

    /// Writes the cell's new text into the file, and gives back the reading of the text it makes.
    fn write(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        value: String,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<impl std::future::Future<Output = Grid> + 'static> {
        let (grid, row) = self.grid_row(row_ix)?;
        let edit = delimited::edit(grid, row, col_ix - 1, &value)?;
        let (delimiter, names) = (grid.delimiter?, grid.names());
        let text = (self.writes.clone()?)(&edit, window, cx)?;
        self.written = Some((row_ix, col_ix, value));
        Some(async move { delimited::parse(text, delimiter, Some(names)) })
    }

    /// The chosen cells as a spreadsheet pastes them: tabs between a row's cells, a line
    /// to a row.
    fn selected_text(&self) -> Option<String> {
        let (block, grid) = (self.block?, self.grid.as_ref()?);
        let rows = (block.rows.0..=block.rows.1).map(|row_ix| match grid.row(row_ix) {
            Some(row) if block.is_rows() => grid.row_as_tsv(row),
            _ => (block.columns.0..=block.columns.1)
                .map(|column| self.text_of(row_ix, column).unwrap_or_default())
                .collect::<Vec<_>>()
                .join("\t"),
        });
        Some(rows.collect::<Vec<_>>().join("\n"))
    }

    /// How wide a character of a cell's text is, at most.
    fn advance(cx: &App) -> f32 {
        f32::from(KitTheme::global(cx).font_size) / theme::REM * TEXT_XS * 0.6
    }

    fn numbers_width(&self, cx: &App) -> Pixels {
        let last = (self.grid.as_ref())
            .and_then(|grid| grid.row(grid.body_len().checked_sub(1)?))
            .map_or(1, |row| row.line + 1);
        px((last.to_string().len() as f32 * Self::advance(cx) + 16.).max(40.))
    }

    fn found(&self, row_ix: usize, col_ix: usize) -> bool {
        (self.find.as_ref()).is_some_and(|find| {
            let cell = (row_ix as u32, col_ix as u32 - 1);
            find.hits.binary_search(&cell).is_ok()
        })
    }
}

impl TableDelegate for Sheet {
    fn columns_count(&self, _: &App) -> usize {
        1 + self.grid.as_ref().map_or(0, |grid| grid.columns)
    }

    fn rows_count(&self, _: &App) -> usize {
        self.grid.as_deref().map_or(0, Grid::body_len)
    }

    fn column(&self, col_ix: usize, cx: &App) -> Column {
        let flush = Edges::all(px(0.));
        if col_ix == 0 {
            return Column::new("line", "")
                .width(self.numbers_width(cx))
                .paddings(flush)
                .fixed_left()
                .resizable(false)
                .movable(false)
                .selectable(false);
        }
        let Some(grid) = &self.grid else {
            return Column::new("empty", "");
        };
        let column = col_ix - 1;
        let letter = letter(grid.first_column + column);
        let named = (grid.name(column)).map_or(0, |name| name.chars().count() + letter.len() + 1);
        let chars = (grid.widths.get(column).copied().unwrap_or(0) as usize)
            .max(named)
            .max(1);
        let width =
            (chars as f32 * Self::advance(cx) + CELL_INSET * 2. + 2.).clamp(NARROWEST, WIDEST);
        Column::new(letter.clone(), letter)
            .width(px(width))
            .min_width(px(NARROWEST / 2.))
            .paddings(flush)
            .movable(false)
    }

    fn render_th(
        &mut self,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let tokens = Tokens::get(cx);
        let named = self.grid.as_ref().filter(|_| col_ix > 0);
        let name = named.and_then(|grid| grid.name(col_ix - 1).map(Cow::into_owned));
        let letter = named.map(|grid| letter(grid.first_column + col_ix - 1));
        let chosen = col_ix > 0 && (self.block).is_some_and(|block| block.holds_column(col_ix));
        let numeric =
            (self.grid.as_ref()).is_some_and(|grid| col_ix > 0 && grid.header_numeric(col_ix - 1));
        h_flex()
            .size_full()
            .gap_1p5()
            .overflow_hidden()
            .text_size(theme::ui_text(TEXT_3XS_H))
            .font_weight(FontWeight::MEDIUM)
            .map(|th| match (&name, numeric) {
                (None, _) => th.justify_center().pl(px(HEADER_END)),
                (Some(_), true) => th.justify_end().pr(px(CELL_INSET - HEADER_END)),
                (Some(_), false) => th.pl(px(CELL_INSET)),
            })
            .children(letter.map(|letter| {
                div()
                    .text_color(if chosen {
                        tokens.text_primary
                    } else {
                        tokens.text_tertiary
                    })
                    .child(letter)
            }))
            .children(name.map(|name| {
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(theme::ui_text(TEXT_XS))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(tokens.text_primary)
                    .child(name)
            }))
    }

    fn render_tr(
        &mut self,
        row_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> Stateful<Div> {
        let tr = div().id(("row", row_ix));
        let Some((grid, row)) = self.grid_row(row_ix) else {
            return tr;
        };
        if row.kind != RowKind::Comment {
            return tr;
        }
        let comment = grid.comment(row).to_owned();
        let tokens = Tokens::get(cx);
        tr.relative().child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .right_0()
                .left(self.numbers_width(cx))
                .px(px(CELL_INSET))
                .flex()
                .items_center()
                .italic()
                .text_color(tokens.text_tertiary)
                .whitespace_nowrap()
                .overflow_hidden()
                .child(comment),
        )
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let tokens = Tokens::get(cx);
        let Some((grid, row)) = self.grid_row(row_ix) else {
            return div();
        };
        if let Some(editing) = (self.editing.as_ref())
            .filter(|editing| (editing.row, editing.column) == (row_ix, col_ix))
        {
            return div()
                .key_context(CELL_CONTEXT)
                .size_full()
                .px(px(CELL_INSET))
                .flex()
                .items_center()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_action(
                    cx.listener(|table, _: &CancelCell, window, cx| cancel(table, window, cx)),
                )
                .on_action(cx.listener(|table, _: &CommitRight, window, cx| {
                    keep(table, Step::Right, window, cx);
                }))
                .on_action(cx.listener(|table, _: &CommitLeft, window, cx| {
                    keep(table, Step::Left, window, cx);
                }))
                .child(
                    Input::new(&editing.input)
                        .appearance(false)
                        .p_0()
                        .h_full()
                        .text_color(tokens.text_primary),
                );
        }
        let place = (row_ix, col_ix);
        let block = self.block;
        let cell = div()
            .relative()
            .size_full()
            .flex()
            .items_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |table, event, window, cx| press(table, place, event, window, cx)),
            )
            .on_mouse_move(cx.listener(move |table, event, _, cx| drag(table, place, event, cx)));
        if col_ix == 0 {
            let chosen = block.is_some_and(|block| block.holds_row(row_ix));
            return cell
                .justify_end()
                .px(px(8.))
                .font_family(theme::mono_font())
                .text_size(theme::ui_text(TEXT_3XS_H))
                .text_color(if chosen {
                    tokens.text_primary
                } else {
                    tokens.text_tertiary
                })
                .when(chosen, |cell| cell.bg(tokens.surface_chosen))
                .child((row.line + 1).to_string());
        }
        let column = col_ix - 1;
        let look = grid.look(row, column);
        let written = (self.written.as_ref())
            .filter(|(row, column, _)| (*row, *column) == (row_ix, col_ix))
            .map(|(_, _, text)| text.clone());
        let drawn = written.or_else(|| match row.kind {
            RowKind::Cells | RowKind::Names => grid.drawn(row, column),
            RowKind::Comment | RowKind::Blank => None,
        });
        let number = grid.numeric(row, column);
        let reached = block.is_some_and(|block| {
            block.from.is_some()
                && !block.is_one_cell()
                && block.holds_row(row_ix)
                && block.holds_column(col_ix)
        });
        let active = block.is_some_and(|block| block.from == Some(place));
        let rule = |cell: Div| cell.absolute().left_0().right_0().h(px(1.));
        cell.pl(px(CELL_INSET + INDENT * f32::from(look.indent())))
            .pr(px(CELL_INSET))
            .border_r_1()
            .border_color(tokens.line_soft)
            .when(look.has(Look::FILLED), |cell| {
                cell.bg(tokens.surface_raised)
            })
            .when(reached, |cell| cell.bg(tokens.accent.opacity(0.13)))
            .when(self.found(row_ix, col_ix), |cell| {
                cell.bg(tokens.warn.opacity(0.24))
            })
            .children(drawn.map(|drawn| {
                div()
                    .w_full()
                    .truncate()
                    .text_color(if look.has(Look::NEGATIVE) {
                        tokens.danger
                    } else {
                        tokens.text_primary
                    })
                    .when(number && row.kind == RowKind::Cells, |text| {
                        text.font_family(theme::mono_font())
                            .text_size(theme::ui_text(TEXT_2XS_H))
                    })
                    .map(|text| match number {
                        _ if look.has(Look::LEFT) => text,
                        _ if look.has(Look::CENTER) => text.text_center(),
                        number if number || look.has(Look::RIGHT) => text.text_right(),
                        _ => text,
                    })
                    .when(row.kind == RowKind::Names || look.has(Look::BOLD), |text| {
                        text.font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(look.has(Look::ITALIC), |text| text.italic())
                    .child(drawn)
            }))
            .when(look.has(Look::RULE_ABOVE), |cell| {
                cell.child(rule(div()).top_0().bg(tokens.border_strong))
            })
            .when(look.has(Look::RULE_BELOW), |cell| {
                cell.child(rule(div()).bottom_0().bg(tokens.border_strong))
            })
            .when(active, |cell| {
                cell.child(
                    div()
                        .absolute()
                        .inset_0()
                        .border(px(1.5))
                        .border_color(tokens.accent),
                )
            })
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, _: &App) -> Option<gpui_kit::SharedString> {
        Some(self.text_of(row_ix, col_ix)?.into_owned().into())
    }

    fn cell_text(&self, row_ix: usize, col_ix: usize, _: &App) -> String {
        self.text_of(row_ix, col_ix)
            .unwrap_or_default()
            .into_owned()
    }

    fn loading(&self, _: &App) -> bool {
        self.grid.is_none()
    }

    fn render_loading(
        &mut self,
        _: Size,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div()
    }

    fn render_empty(
        &mut self,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div()
    }
}
