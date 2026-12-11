//! Renders `sikemux-markdown` ASTs into width-wrapped Ratatui `Line`s using the single
//! Unicode width oracle (`text.rs`) and `textmate-highlight` (`syntax.rs`).

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use sikemux_markdown::{MarkdownOptions, MdElement, MdNode};

use crate::syntax;
use crate::text::{
    display_width, truncate_ellipsis, wrap_code_spans, wrap_plain_adaptive, wrap_styled_runs,
    StyledRun,
};
use crate::theme::TuiTheme;

/// How a piece of prose is drawn: its ink, and which `@Name`s in it are agents of this chat.
#[derive(Clone, Copy)]
pub struct Prose<'a> {
    pub theme: &'a TuiTheme,
    pub quiet: bool,
    pub named: &'a [String],
}

/// Parses and renders markdown text to fit within `width` cells.
pub fn render_markdown(text: &str, width: usize, prose: Prose<'_>) -> Vec<Line<'static>> {
    let options = MarkdownOptions {
        gfm: true,
        file_paths: true,
        references: true,
        math: true,
        ..MarkdownOptions::default()
    };
    let blocks = sikemux_markdown::parse(text, options, 0);
    let base_style = if prose.quiet {
        prose.theme.muted()
    } else {
        prose.theme.text()
    };
    let mut out = Vec::new();
    for (idx, block) in blocks.iter().enumerate() {
        if idx > 0 {
            out.push(Line::default());
        }
        render_block(block, width.max(8), prose, base_style, 0, &mut out);
    }
    out
}

/// A name as a small pill: an agent, an image, a file. `ground` is what it sits on, so its
/// rounded ends blend in.
pub fn pill(label: &str, theme: &TuiTheme, ground: Color) -> Vec<StyledRun> {
    if theme.no_color {
        return vec![StyledRun::new(
            label,
            Style::default().add_modifier(Modifier::BOLD),
        )];
    }
    let fill = theme.chip_on(ground);
    let end = Style::default().fg(fill).bg(ground);
    vec![
        StyledRun::new("▐", end),
        StyledRun::new(label, Style::default().fg(theme.text_primary).bg(fill)),
        StyledRun::new("▌", end),
    ]
}

fn render_block(
    element: &MdElement,
    width: usize,
    prose: Prose<'_>,
    base: Style,
    indent: usize,
    out: &mut Vec<Line<'static>>,
) {
    let theme = prose.theme;
    let pad = " ".repeat(indent);
    let padded = |pad: &str| -> Vec<Span<'static>> {
        if pad.is_empty() {
            Vec::new()
        } else {
            vec![Span::raw(pad.to_owned())]
        }
    };
    match element {
        MdElement::P { c } => {
            let mut runs = Vec::new();
            collect_inline(c, base, prose, &mut runs);
            out.extend(wrap_styled_runs(&runs, width, padded(&pad), padded(&pad)));
        }
        MdElement::H { l, c } => {
            let heading_style = if *l <= 2 {
                base.fg(theme.text_primary).add_modifier(Modifier::BOLD)
            } else {
                base.add_modifier(Modifier::BOLD)
            };
            let heading_style = if theme.no_color {
                Style::default().add_modifier(Modifier::BOLD)
            } else {
                heading_style
            };
            let mut runs = Vec::new();
            collect_inline(c, heading_style, prose, &mut runs);
            out.extend(wrap_styled_runs(&runs, width, padded(&pad), padded(&pad)));
        }
        MdElement::Quote { c } => {
            let bar = Span::styled("│ ".to_owned(), theme.guide());
            let quote_style = if prose.quiet { base } else { theme.secondary() };
            for child in c {
                match child {
                    MdNode::Element(el) => {
                        let mut sub = Vec::new();
                        render_block(
                            el,
                            width.saturating_sub(indent + 2).max(6),
                            prose,
                            quote_style,
                            0,
                            &mut sub,
                        );
                        for mut line in sub {
                            let mut spans = vec![Span::raw(pad.clone()), bar.clone()];
                            spans.append(&mut line.spans);
                            out.push(Line::from(spans));
                        }
                    }
                    MdNode::Text(t) => {
                        let runs = vec![StyledRun::new(t.clone(), quote_style)];
                        let prefix = vec![Span::raw(pad.clone()), bar.clone()];
                        out.extend(wrap_styled_runs(&runs, width, prefix.clone(), prefix));
                    }
                }
            }
        }
        MdElement::Ul { c } => {
            for item in c {
                if let MdNode::Element(MdElement::Li { checked, c: inner }) = item {
                    let bullet = match checked {
                        Some(true) => {
                            Span::styled("☑ ".to_owned(), Style::default().fg(theme.live))
                        }
                        Some(false) => Span::styled("☐ ".to_owned(), theme.muted()),
                        None => Span::styled("• ".to_owned(), theme.guide()),
                    };
                    render_list_item(inner, width, prose, base, indent, bullet, out);
                }
            }
        }
        MdElement::Ol { start, c } => {
            let mut n = start.unwrap_or(1);
            for item in c {
                if let MdNode::Element(MdElement::Li { c: inner, .. }) = item {
                    let bullet = Span::styled(format!("{n}. "), theme.muted());
                    render_list_item(inner, width, prose, base, indent, bullet, out);
                    n = n.saturating_add(1);
                }
            }
        }
        MdElement::Pre { lang, name, v } => {
            render_code_block(
                lang.as_deref(),
                name.as_deref(),
                v,
                width,
                indent,
                theme,
                out,
            );
        }
        MdElement::Hr => {
            let rule_w = width.saturating_sub(indent).max(4);
            out.push(Line::from(vec![
                Span::raw(pad),
                Span::styled("─".repeat(rule_w), theme.hairline()),
            ]));
        }
        MdElement::Table { head, rows, .. } => {
            render_table(head.as_deref(), rows, width, indent, theme, out);
        }
        MdElement::Details { summary, open, c } => {
            let icon = if *open { "▾ " } else { "▸ " };
            out.push(Line::from(vec![
                Span::raw(pad.clone()),
                Span::styled(icon.to_owned(), theme.muted()),
                Span::styled(
                    summary.clone(),
                    theme.secondary().add_modifier(Modifier::BOLD),
                ),
            ]));
            if *open {
                for node in c {
                    if let MdNode::Element(el) = node {
                        render_block(el, width, prose, base, indent + 2, out);
                    }
                }
            }
        }
        MdElement::Div { c, .. } | MdElement::Fndef { c, .. } => {
            for node in c {
                if let MdNode::Element(el) = node {
                    render_block(el, width, prose, base, indent, out);
                }
            }
        }
        _ => {
            let mut runs = Vec::new();
            collect_inline(&[MdNode::Element(element.clone())], base, prose, &mut runs);
            if !runs.is_empty() {
                out.extend(wrap_styled_runs(&runs, width, padded(&pad), padded(&pad)));
            }
        }
    }
}

fn render_list_item(
    children: &[MdNode],
    width: usize,
    prose: Prose<'_>,
    base: Style,
    indent: usize,
    bullet: Span<'static>,
    out: &mut Vec<Line<'static>>,
) {
    let pad = " ".repeat(indent);
    let bullet_w = display_width(bullet.content.as_ref());
    let hang = || vec![Span::raw(format!("{pad}{}", " ".repeat(bullet_w)))];
    let mut inline_runs = Vec::new();
    let mut first_done = false;

    for child in children {
        match child {
            MdNode::Element(MdElement::P { c }) if !first_done => {
                collect_inline(c, base, prose, &mut inline_runs);
                let first = vec![Span::raw(pad.clone()), bullet.clone()];
                out.extend(wrap_styled_runs(&inline_runs, width, first, hang()));
                inline_runs.clear();
                first_done = true;
            }
            MdNode::Element(
                el @ (MdElement::Ul { .. } | MdElement::Ol { .. } | MdElement::Pre { .. }),
            ) => {
                if !inline_runs.is_empty() {
                    let first = vec![Span::raw(pad.clone()), bullet.clone()];
                    out.extend(wrap_styled_runs(&inline_runs, width, first, hang()));
                    inline_runs.clear();
                    first_done = true;
                }
                render_block(el, width, prose, base, indent + bullet_w, out);
            }
            other => {
                collect_inline(std::slice::from_ref(other), base, prose, &mut inline_runs);
            }
        }
    }

    if !inline_runs.is_empty() || !first_done {
        let first = if first_done {
            hang()
        } else {
            vec![Span::raw(pad.clone()), bullet]
        };
        out.extend(wrap_styled_runs(&inline_runs, width, first, hang()));
    }
}

/// A code block on its own lifted surface: a quiet language line, then the code, with half a
/// line of the surface above and below.
fn render_code_block(
    lang: Option<&str>,
    name: Option<&str>,
    code: &str,
    width: usize,
    indent: usize,
    theme: &TuiTheme,
    out: &mut Vec<Line<'static>>,
) {
    let pad = " ".repeat(indent);
    let block_w = width.saturating_sub(indent).max(10);
    let label = name.or(lang).filter(|s| !s.is_empty());
    let highlighted = syntax::highlight_lines(lang, code.trim_end_matches('\n'), theme);

    if theme.no_color {
        let inner_w = block_w.saturating_sub(2);
        if let Some(label) = label {
            out.push(Line::from(vec![
                Span::raw(pad.clone()),
                Span::styled("│ ".to_owned(), theme.guide()),
                Span::styled(truncate_ellipsis(label, inner_w), theme.muted()),
            ]));
        }
        for line_spans in highlighted {
            for fitted in wrap_code_spans(line_spans, inner_w) {
                let mut row = vec![
                    Span::raw(pad.clone()),
                    Span::styled("│ ".to_owned(), theme.guide()),
                ];
                row.extend(fitted);
                out.push(Line::from(row));
            }
        }
        return;
    }

    let ground = theme.surface_code;
    let on_ground = Style::default().bg(ground);
    let edge = Style::default().fg(ground);
    let inner_w = block_w.saturating_sub(4);
    let half_row = |half: &str| -> Line<'static> {
        Line::from(vec![
            Span::raw(pad.clone()),
            Span::styled(half.repeat(block_w), edge),
        ])
    };

    out.push(half_row("▄"));
    if let Some(label) = label {
        let shown = truncate_ellipsis(label, inner_w);
        let rest = inner_w.saturating_sub(display_width(&shown));
        out.push(Line::from(vec![
            Span::raw(pad.clone()),
            Span::styled("  ".to_owned(), on_ground),
            Span::styled(shown, theme.muted().bg(ground)),
            Span::styled(" ".repeat(rest + 2), on_ground),
        ]));
    }
    for line_spans in highlighted {
        for fitted in wrap_code_spans(line_spans, inner_w) {
            let used: usize = fitted
                .iter()
                .map(|span| display_width(span.content.as_ref()))
                .sum();
            let mut row = vec![
                Span::raw(pad.clone()),
                Span::styled("  ".to_owned(), on_ground),
            ];
            row.extend(
                fitted
                    .into_iter()
                    .map(|span| Span::styled(span.content, span.style.bg(ground))),
            );
            row.push(Span::styled(
                " ".repeat(inner_w.saturating_sub(used) + 2),
                on_ground,
            ));
            out.push(Line::from(row));
        }
    }
    out.push(half_row("▀"));
}

fn render_table(
    head: Option<&[Vec<MdNode>]>,
    rows: &[Vec<Vec<MdNode>>],
    width: usize,
    indent: usize,
    theme: &TuiTheme,
    out: &mut Vec<Line<'static>>,
) {
    let cols = head
        .map(|h| h.len())
        .or_else(|| rows.first().map(Vec::len))
        .unwrap_or(0);
    if cols == 0 {
        return;
    }
    let cells_of = |row: &[Vec<MdNode>]| -> Vec<String> {
        (0..cols)
            .map(|col| {
                let mut text = String::new();
                if let Some(cell) = row.get(col) {
                    flatten_text(cell, &mut text);
                }
                text.split_whitespace().collect::<Vec<_>>().join(" ")
            })
            .collect()
    };
    let head = head.map(cells_of);
    let body: Vec<Vec<String>> = rows.iter().map(|row| cells_of(row)).collect();

    let gaps = cols.saturating_sub(1) * TABLE_GAP;
    let avail = width
        .saturating_sub(indent)
        .saturating_sub(gaps)
        .max(cols * 4);
    let mut natural = vec![1usize; cols];
    for row in head.iter().chain(body.iter()) {
        for (want, cell) in natural.iter_mut().zip(row) {
            *want = (*want).max(display_width(cell));
        }
    }
    let widths = column_widths(&natural, avail);
    let table_w = widths.iter().sum::<usize>() + gaps;
    let pad = " ".repeat(indent);
    let rule = || {
        Line::from(vec![
            Span::raw(pad.clone()),
            Span::styled("─".repeat(table_w), theme.hairline()),
        ])
    };

    if let Some(head) = &head {
        table_row(
            head,
            &widths,
            &pad,
            theme.secondary().add_modifier(Modifier::BOLD),
            out,
        );
        out.push(rule());
    }
    let tall = body.iter().any(|row| {
        row.iter()
            .zip(&widths)
            .any(|(cell, width)| display_width(cell) > *width)
    });
    for (idx, row) in body.iter().enumerate() {
        if tall && idx > 0 {
            out.push(rule());
        }
        table_row(row, &widths, &pad, theme.text(), out);
    }
}

const TABLE_GAP: usize = 3;

/// Shares `avail` cells among columns: one that fits keeps what it asks for, and the rest
/// split what is left evenly.
fn column_widths(natural: &[usize], avail: usize) -> Vec<usize> {
    let mut widths: Vec<Option<usize>> = vec![None; natural.len()];
    let mut left = avail;
    loop {
        let open = widths.iter().filter(|width| width.is_none()).count();
        if open == 0 {
            break;
        }
        let share = (left / open).max(4);
        let mut settled = false;
        for (width, &want) in widths.iter_mut().zip(natural) {
            if width.is_none() && want <= share {
                *width = Some(want);
                left = left.saturating_sub(want);
                settled = true;
            }
        }
        if !settled {
            for width in widths.iter_mut().filter(|width| width.is_none()) {
                *width = Some(share);
            }
        }
    }
    widths.into_iter().flatten().collect()
}

fn table_row(
    cells: &[String],
    widths: &[usize],
    pad: &str,
    style: Style,
    out: &mut Vec<Line<'static>>,
) {
    let wrapped: Vec<Vec<String>> = cells
        .iter()
        .zip(widths)
        .map(|(cell, width)| wrap_plain_adaptive(cell, *width))
        .collect();
    let height = wrapped.iter().map(Vec::len).max().unwrap_or(1).max(1);
    for line in 0..height {
        let mut spans = vec![Span::raw(pad.to_owned())];
        for (col, (cell, width)) in wrapped.iter().zip(widths).enumerate() {
            if col > 0 {
                spans.push(Span::raw(" ".repeat(TABLE_GAP)));
            }
            let text = cell.get(line).map_or("", String::as_str);
            let rest = width.saturating_sub(display_width(text));
            spans.push(Span::styled(format!("{text}{}", " ".repeat(rest)), style));
        }
        out.push(Line::from(spans));
    }
}

fn flatten_text(nodes: &[MdNode], out: &mut String) {
    for node in nodes {
        match node {
            MdNode::Text(t) => out.push_str(t),
            MdNode::Element(MdElement::Code { v, .. } | MdElement::Pre { v, .. }) => {
                out.push_str(v)
            }
            MdNode::Element(
                MdElement::P { c }
                | MdElement::Em { c }
                | MdElement::Strong { c }
                | MdElement::Del { c }
                | MdElement::Faint { c }
                | MdElement::A { c, .. }
                | MdElement::Path { c, .. },
            ) => flatten_text(c, out),
            MdNode::Element(_) => {}
        }
    }
}

fn code_style(base: Style, theme: &TuiTheme) -> Style {
    if theme.no_color {
        base.add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.code_ink).bg(theme.code_tint)
    }
}

fn link_style(base: Style, theme: &TuiTheme) -> Style {
    if theme.no_color {
        base.add_modifier(Modifier::UNDERLINED)
    } else {
        base.fg(theme.link).add_modifier(Modifier::UNDERLINED)
    }
}

/// `@Name` when `Name` is one of this chat's agents, else nothing.
fn named_agent<'a>(text: &'a str, named: &[String]) -> Option<&'a str> {
    let name = text.strip_prefix('@')?;
    named.iter().any(|known| known == name).then_some(text)
}

/// Splits `text` at each `@Name` that names an agent of this chat, which becomes a pill.
fn push_prose(text: &str, style: Style, prose: Prose<'_>, out: &mut Vec<StyledRun>) {
    if prose.named.is_empty() || !text.contains('@') {
        out.push(StyledRun::new(text, style));
        return;
    }
    let mut plain = String::new();
    let mut word = String::new();
    let flush_word = |word: &mut String, plain: &mut String, out: &mut Vec<StyledRun>| {
        if word.is_empty() {
            return;
        }
        let name_len = word
            .char_indices()
            .skip(1)
            .find(|(_, ch)| !(ch.is_alphanumeric() || *ch == '_'))
            .map_or(word.len(), |(at, _)| at);
        let (mention, rest) = word.split_at(name_len);
        match named_agent(mention, prose.named) {
            Some(label) => {
                if !plain.is_empty() {
                    out.push(StyledRun::new(std::mem::take(plain), style));
                }
                out.extend(pill(label, prose.theme, Color::Reset));
                plain.push_str(rest);
            }
            None => plain.push_str(word),
        }
        word.clear();
    };

    let mut before: Option<char> = None;
    for ch in text.chars() {
        let starts_mention = ch == '@' && before.is_none_or(|b| !b.is_alphanumeric());
        if starts_mention {
            flush_word(&mut word, &mut plain, out);
            word.push(ch);
        } else if !word.is_empty() && !ch.is_whitespace() {
            word.push(ch);
        } else {
            flush_word(&mut word, &mut plain, out);
            plain.push(ch);
        }
        before = Some(ch);
    }
    flush_word(&mut word, &mut plain, out);
    if !plain.is_empty() {
        out.push(StyledRun::new(plain, style));
    }
}

fn collect_inline(nodes: &[MdNode], style: Style, prose: Prose<'_>, out: &mut Vec<StyledRun>) {
    let theme = prose.theme;
    for node in nodes {
        match node {
            MdNode::Text(text) => push_prose(text, style, prose, out),
            MdNode::Element(el) => match el {
                MdElement::Strong { c } => {
                    collect_inline(c, style.add_modifier(Modifier::BOLD), prose, out)
                }
                MdElement::Em { c } => {
                    collect_inline(c, style.add_modifier(Modifier::ITALIC), prose, out)
                }
                MdElement::Del { c } => {
                    collect_inline(c, style.add_modifier(Modifier::CROSSED_OUT), prose, out)
                }
                MdElement::Faint { c } => collect_inline(c, theme.muted(), prose, out),
                MdElement::Code { v, .. } => match named_agent(v.trim(), prose.named) {
                    Some(label) => out.extend(pill(label, theme, Color::Reset)),
                    None => out.push(StyledRun::new(v.clone(), code_style(style, theme))),
                },
                MdElement::A { href, c, .. } => {
                    let mut label = String::new();
                    flatten_text(c, &mut label);
                    let text = if label.is_empty() {
                        href.clone()
                    } else {
                        label
                    };
                    out.push(StyledRun::with_link(
                        text,
                        link_style(style, theme),
                        href.clone(),
                    ));
                }
                // The core marks anything shaped like a path; only the Mac app can check that
                // the file is there, so here it reads as the text it was written as.
                MdElement::Path { c, .. } => collect_inline(c, style, prose, out),
                MdElement::Br => out.push(StyledRun::new("\n", style)),
                MdElement::Fnref { n } => out.push(StyledRun::new(format!("[{n}]"), theme.muted())),
                MdElement::Img { alt, .. } => {
                    let label = if alt.is_empty() {
                        "image"
                    } else {
                        alt.as_str()
                    };
                    out.push(StyledRun::new(format!("[{label}]"), theme.muted()));
                }
                _ => {}
            },
        }
    }
}
