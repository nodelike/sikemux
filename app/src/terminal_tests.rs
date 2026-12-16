use std::sync::Arc;

use gpui_kit::{point, px, size, Bounds, Subscription, TestAppContext};
use sikemux_grid::{Row, Span, Style};
use sikemux_wire::terminal::GridPoint;

use super::Terminal;

const COLS: u16 = 20;
const ROWS: u16 = 5;
const CELL: f32 = 10.;

/// A terminal 20 columns by 5 rows of 10px cells drawn at the window's top left, with
/// `history` lines above the screen and `rows` written from the oldest one down.
fn terminal(cx: &mut TestAppContext, history: u64, rows: &[(&str, bool)]) -> Terminal {
    let focus = cx.update(|cx| cx.focus_handle());
    let mut terminal = Terminal::new(focus, [Subscription::new(|| {}), Subscription::new(|| {})]);
    let header = &mut terminal.screen.header;
    header.cols = COLS;
    header.rows = ROWS;
    header.history_end = history;
    header.history_len = history as u32;
    terminal.bounds = Bounds::new(
        point(px(0.), px(0.)),
        size(px(CELL * f32::from(COLS)), px(CELL * f32::from(ROWS))),
    );
    terminal.cell = size(px(CELL), px(CELL));
    for (line, (text, wrapped)) in rows.iter().enumerate() {
        let row = Arc::new(Row {
            wrapped: *wrapped,
            spans: vec![Span {
                style: Arc::new(Style::default()),
                text: (*text).to_owned(),
                col: 0,
                width: text.chars().count() as u16,
                wide: false,
                cluster: false,
            }],
        });
        let line = line as u64;
        if line < history {
            terminal.history.insert(line, row);
        } else {
            terminal.screen.rows.push(row);
        }
    }
    terminal
}

fn at(line: u64, col: u16) -> GridPoint {
    GridPoint { line, col }
}

#[gpui::test]
fn dragging_past_the_top_scrolls_back_and_extends_the_selection(cx: &mut TestAppContext) {
    let mut terminal = terminal(cx, 100, &[]);
    terminal.anchor = Some(at(102, 4));

    assert!(terminal.drag_to(point(px(75.), px(-25.))));
    assert_eq!(terminal.selection, Some((at(100, 7), at(102, 4))));
    assert!(terminal.edge_speed() < 0.);

    for _ in 0..20 {
        assert_eq!(terminal.edge_tick().map(|_| ()), Some(()));
    }
    let top = terminal.top_line();
    assert!(top < 100, "still at the top line {top}");
    assert_eq!(terminal.selection, Some((at(top, 7), at(102, 4))));

    terminal.anchor = None;
    assert_eq!(terminal.edge_tick(), None);
    assert!(!terminal.edge_scrolling);
}

#[gpui::test]
fn dragging_past_the_bottom_scrolls_toward_the_output(cx: &mut TestAppContext) {
    let mut terminal = terminal(cx, 100, &[]);
    terminal.top = Some(40);
    terminal.anchor = Some(at(41, 0));

    terminal.drag_to(point(px(35.), px(90.)));
    assert!(terminal.edge_speed() > 0.);
    for _ in 0..20 {
        terminal.edge_tick();
    }
    let top = terminal.top_line();
    assert!(top > 40, "never left line {top}");
    assert_eq!(terminal.selection, Some((at(41, 0), at(top + 4, 3))));

    terminal.drag_to(point(px(35.), px(25.)));
    assert_eq!(terminal.edge_tick(), None);
    assert_eq!(terminal.top_line(), top);
}

#[gpui::test]
fn a_web_address_wrapped_across_rows_is_one_link(cx: &mut TestAppContext) {
    let address = "https://accounts.example.com/o/oauth2/auth?client_id=abc&scope=openid";
    let rows = [
        ("Visit:", false),
        ("https://accounts.exa", true),
        ("mple.com/o/oauth2/au", true),
        ("th?client_id=abc&sco", true),
        ("pe=openid", false),
    ];
    let mut terminal = terminal(cx, 0, &rows);

    for point in [at(1, 0), at(2, 9), at(4, 3)] {
        let link = terminal.link_at(point).expect("a link");
        assert_eq!(link.uri, address);
        assert_eq!((link.start, link.end), (at(1, 0), at(4, 8)));
    }
    assert!(terminal.link_at(at(0, 2)).is_none());

    terminal.select_word(at(3, 5));
    assert_eq!(terminal.selection, Some((at(1, 0), at(4, 8))));
}
