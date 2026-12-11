//! A delimited text file drawn as a table whose cells edit the file's text, or a workbook's
//! sheet drawn as a read-only one.

mod delimited;
mod grid;
mod workbook;

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::table::{
    Column, DataTable, TableDelegate, TableEvent, TableSelection, TableState,
};
use gpui_kit::component::theme::Theme as KitTheme;
use gpui_kit::component::{h_flex, Sizable, Size};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    actions, div, px, AnyElement, App, AppContext, ClipboardItem, Context, Div, Entity, Focusable,
    InteractiveElement, IntoElement, KeyBinding, MouseButton, ParentElement, Pixels, Stateful,
    Styled, Subscription, Task, Window,
};

use crate::theme::{self, Tokens};
pub(crate) use delimited::Edit;
pub(crate) use grid::Grid;
use grid::{Row, RowKind};

actions!(
    sheet,
    [CopyCells, EditCell, CancelCell, CommitRight, CommitLeft]
);

const CONTEXT: &str = "SheetTable";
const CELL_CONTEXT: &str = "SheetCell";
const NARROWEST: f32 = 48.;
const WIDEST: f32 = 320.;
/// A cell's padding on both sides, with room for a column's resize handle.
const CELL_PADDING: f32 = 14.;

pub fn install(cx: &mut App) {
    let copy = if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    };
    let cell = Some("SheetCell > Input");
    cx.bind_keys([
        KeyBinding::new(copy, CopyCells, Some(CONTEXT)),
        KeyBinding::new("enter", EditCell, Some(CONTEXT)),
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
    grid: Option<Grid>,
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
    cx.new(|cx| {
        TableState::new(Sheet::default(), window, cx)
            .cell_selectable(true)
            .row_header(false)
            .col_movable(false)
            .sortable(false)
    })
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
    sheet.grid = Some(grid);
    sheet.written = None;
    sheet.stale = false;
    table.refresh(cx);
    clear_out_of_bounds(table, cx);
    cx.notify();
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
            sheet.grid = Some(opened.grid);
            sheet.book = Some(Book {
                open: opened.book,
                names: opened.names,
                shown: opened.shown,
            });
            table.refresh(cx);
            clear_out_of_bounds(table, cx);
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
        sheet.grid = None;
        table.clear_selection(cx);
        table.refresh(cx);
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

pub(crate) fn view(table: &Entity<TableState<Sheet>>) -> AnyElement {
    let copied = table.clone();
    let edited = table.clone();
    div()
        .key_context(CONTEXT)
        .flex_1()
        .min_h_0()
        .font_family(theme::mono_font())
        .on_action(move |_: &CopyCells, _, cx| {
            if let Some(text) = copied
                .read(cx)
                .delegate()
                .selected_text(copied.read(cx).selection())
            {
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
        .child(
            DataTable::new(table)
                .bordered(false)
                .stripe(false)
                .with_size(Size::XSmall),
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

    fn selected_text(&self, selection: TableSelection) -> Option<String> {
        let grid = self.grid.as_ref()?;
        match selection {
            TableSelection::Cell(row, column) => Some(self.text_of(row, column)?.into_owned()),
            TableSelection::Row(row) => Some(grid.row_as_tsv(grid.row(row)?)),
            TableSelection::Column(column) => Some(
                (0..grid.body_len())
                    .map(|row| self.text_of(row, column).unwrap_or_default())
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            TableSelection::None => None,
        }
    }

    /// How wide a character of a cell's text is.
    fn advance(cx: &App) -> f32 {
        f32::from(KitTheme::global(cx).font_size) * 0.75 * 0.6
    }

    fn numbers_width(&self, cx: &App) -> Pixels {
        let last = (self.grid.as_ref())
            .and_then(|grid| grid.row(grid.body_len().checked_sub(1)?))
            .map_or(1, |row| row.line + 1);
        px(last.to_string().len() as f32 * Self::advance(cx) + CELL_PADDING)
    }
}

impl TableDelegate for Sheet {
    fn columns_count(&self, _: &App) -> usize {
        1 + self.grid.as_ref().map_or(0, |grid| grid.columns)
    }

    fn rows_count(&self, _: &App) -> usize {
        self.grid.as_ref().map_or(0, Grid::body_len)
    }

    fn column(&self, col_ix: usize, cx: &App) -> Column {
        if col_ix == 0 {
            return Column::new("line", "")
                .width(self.numbers_width(cx))
                .fixed_left()
                .text_right()
                .resizable(false)
                .movable(false)
                .selectable(false);
        }
        let Some(grid) = &self.grid else {
            return Column::new("empty", "");
        };
        let column = col_ix - 1;
        let chars = grid.widths.get(column).copied().unwrap_or(0).max(1) as f32;
        let width = (chars * Self::advance(cx) + CELL_PADDING).clamp(NARROWEST, WIDEST);
        let letter = letter(grid.first_column + column);
        Column::new(letter.clone(), letter)
            .width(px(width))
            .min_width(px(NARROWEST / 2.))
            .movable(false)
            .when(grid.header_numeric(column), Column::text_right)
    }

    fn render_th(
        &mut self,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let tokens = Tokens::get(cx);
        let name = (self.grid.as_ref())
            .filter(|_| col_ix > 0)
            .and_then(|grid| grid.name(col_ix - 1).map(Cow::into_owned));
        let letter = (col_ix > 0).then(|| self.column(col_ix, cx).name);
        h_flex()
            .size_full()
            .gap_1p5()
            .overflow_hidden()
            .font_family(theme::ui_font())
            .children(letter.map(|letter| div().text_color(tokens.text_tertiary).child(letter)))
            .children(name.map(|name| {
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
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
                .px_2()
                .flex()
                .items_center()
                .italic()
                .text_xs()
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
                .w_full()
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
        if col_ix == 0 {
            return div()
                .text_color(tokens.ink_faint)
                .child((row.line + 1).to_string());
        }
        let written = (self.written.as_ref())
            .filter(|(row, column, _)| (*row, *column) == (row_ix, col_ix))
            .map(|(_, _, text)| text.clone());
        let Some(drawn) = written.or_else(|| match row.kind {
            RowKind::Cells | RowKind::Names => grid.drawn(row, col_ix - 1),
            RowKind::Comment | RowKind::Blank => None,
        }) else {
            return div();
        };
        div()
            .w_full()
            .truncate()
            .when(grid.numeric(row, col_ix - 1), |cell| cell.text_right())
            .text_color(tokens.text_primary)
            .when(row.kind == RowKind::Names, |cell| {
                cell.font_weight(gpui_kit::FontWeight::SEMIBOLD)
            })
            .child(drawn)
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
