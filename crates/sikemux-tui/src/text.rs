//! Single Unicode width and wrapping oracle built on `unicode-segmentation` and
//! `unicode-width`. Never slices UTF-8 strings by byte or char indices.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Terminal display width of a single grapheme cluster.
pub fn grapheme_width(grapheme: &str) -> usize {
    if grapheme == "\t" {
        return 4;
    }
    if grapheme.chars().all(char::is_control) {
        return 0;
    }
    UnicodeWidthStr::width(grapheme)
}

/// Terminal display width of `text` summed by extended grapheme clusters.
pub fn display_width(text: &str) -> usize {
    text.graphemes(true).map(grapheme_width).sum()
}

/// Truncates `text` to fit within `max_width` terminal cells, appending `…` when clipped.
/// The cut falls after a whole word when one ends in the second half of what fits.
pub fn truncate_ellipsis(text: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if display_width(text) <= max_width {
        return text.to_owned();
    }
    if max_width == 1 {
        return "…".to_owned();
    }
    let budget = max_width.saturating_sub(1);
    let mut out = String::new();
    let mut used = 0usize;
    for g in text.graphemes(true) {
        let w = grapheme_width(g);
        if used.saturating_add(w) > budget {
            break;
        }
        out.push_str(g);
        used = used.saturating_add(w);
    }
    let mid_word = text
        .get(out.len()..)
        .and_then(|rest| rest.chars().next())
        .is_some_and(|next| !next.is_whitespace());
    if mid_word {
        if let Some(space) = out.rfind(' ').filter(|space| space * 2 >= out.len()) {
            out.truncate(space);
        }
    }
    let kept = out.trim_end_matches([' ', ',', ';', ':']).len();
    out.truncate(kept);
    out.push('…');
    out
}

/// Truncates `text` without ellipsis so it never exceeds `max_width` cells.
pub fn truncate_plain(text: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0usize;
    for g in text.graphemes(true) {
        let w = grapheme_width(g);
        if used.saturating_add(w) > max_width {
            break;
        }
        out.push_str(g);
        used = used.saturating_add(w);
    }
    out
}

/// Splits `text` into grapheme clusters as owned strings.
pub fn graphemes(text: &str) -> Vec<String> {
    text.graphemes(true).map(str::to_owned).collect()
}

/// Adaptive URL-aware line wrapper. Preserves URLs on their own line when they fit
/// within `max_width` instead of breaking on `/` or `-`, and falls back to grapheme-safe
/// splitting for wide glyphs and tokens longer than `max_width`.
pub fn wrap_plain_adaptive(text: &str, max_width: usize) -> Vec<String> {
    let width = max_width.max(1);
    let mut out = Vec::new();
    for raw_line in text.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() {
            out.push(String::new());
            continue;
        }
        wrap_single_line(line, width, &mut out);
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

/// Wraps to at most `max_lines` rows; text left over ends the last row in "…".
pub fn wrap_clamped(text: &str, max_width: usize, max_lines: usize) -> Vec<String> {
    let mut lines = wrap_plain_adaptive(text, max_width);
    if lines.len() > max_lines {
        let rest = lines.split_off(max_lines.saturating_sub(1)).join(" ");
        lines.push(truncate_ellipsis(&rest, max_width));
    }
    lines
}

fn is_url_token(word: &str) -> bool {
    let trimmed = word.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '<' | '>' | ','));
    trimmed.starts_with("https://")
        || trimmed.starts_with("http://")
        || trimmed.starts_with("sikemux://")
        || trimmed.starts_with("file://")
}

fn wrap_single_line(line: &str, max_width: usize, out: &mut Vec<String>) {
    let mut current = String::new();
    let mut current_width = 0usize;

    let mut tokens: Vec<(String, bool)> = Vec::new();
    let mut buf = String::new();
    let mut in_space = false;
    for g in line.graphemes(true) {
        let space = g.chars().all(char::is_whitespace);
        if buf.is_empty() {
            in_space = space;
            buf.push_str(g);
        } else if space == in_space {
            buf.push_str(g);
        } else {
            tokens.push((std::mem::take(&mut buf), in_space));
            in_space = space;
            buf.push_str(g);
        }
    }
    if !buf.is_empty() {
        tokens.push((buf, in_space));
    }

    for (token, space) in tokens {
        let tok_width = display_width(&token);
        if space {
            if current.is_empty() {
                // Keep leading indentation on the first wrapped line only.
                if out.is_empty() && tok_width < max_width {
                    current.push_str(&token);
                    current_width = current_width.saturating_add(tok_width);
                }
                continue;
            }
            if current_width.saturating_add(tok_width) <= max_width {
                current.push_str(&token);
                current_width = current_width.saturating_add(tok_width);
            } else {
                out.push(std::mem::take(&mut current));
                current_width = 0;
            }
            continue;
        }

        if current_width.saturating_add(tok_width) <= max_width {
            current.push_str(&token);
            current_width = current_width.saturating_add(tok_width);
            continue;
        }

        // URL or normal word that fits cleanly on a fresh line: move to next line intact.
        if !current.is_empty() && tok_width <= max_width {
            out.push(current.trim_end().to_owned());
            current.clear();
            current.push_str(&token);
            current_width = tok_width;
            continue;
        }

        // Token wider than `max_width`: if it's a URL and we already have text on this line,
        // start it on a new line so the URL stays as contiguous as possible.
        if !current.is_empty() && is_url_token(&token) {
            out.push(current.trim_end().to_owned());
            current.clear();
            current_width = 0;
        }

        for g in token.graphemes(true) {
            let gw = grapheme_width(g);
            if current_width > 0 && current_width.saturating_add(gw) > max_width {
                out.push(std::mem::take(&mut current));
                current_width = 0;
            }
            current.push_str(g);
            current_width = current_width.saturating_add(gw);
        }
    }

    if !current.is_empty() {
        out.push(current);
    }
}

/// Styled piece of inline text fed into the grapheme-safe wrapper.
#[derive(Clone, Debug)]
pub struct StyledRun {
    pub text: String,
    pub style: Style,
    pub link: Option<String>,
}

impl StyledRun {
    pub fn new(text: impl Into<String>, style: Style) -> Self {
        Self {
            text: text.into(),
            style,
            link: None,
        }
    }

    pub fn with_link(text: impl Into<String>, style: Style, url: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            style,
            link: Some(url.into()),
        }
    }
}

enum WrapToken {
    Word {
        pieces: Vec<(String, Style)>,
        width: usize,
        keep_whole: bool,
    },
    Space {
        text: String,
        style: Style,
        width: usize,
    },
    Break,
}

fn wrap_tokens(runs: &[StyledRun]) -> Vec<WrapToken> {
    let mut tokens = Vec::new();
    let mut word: Vec<(String, Style)> = Vec::new();
    let mut word_width = 0usize;
    let mut word_is_link = false;

    let end_word = |tokens: &mut Vec<WrapToken>,
                    word: &mut Vec<(String, Style)>,
                    word_width: &mut usize,
                    word_is_link: &mut bool| {
        if word.is_empty() {
            return;
        }
        let whole: String = word.iter().map(|(text, _)| text.as_str()).collect();
        tokens.push(WrapToken::Word {
            pieces: std::mem::take(word),
            width: std::mem::take(word_width),
            keep_whole: std::mem::take(word_is_link) || is_url_token(&whole),
        });
    };

    for run in runs {
        for (line_idx, segment) in run.text.split('\n').enumerate() {
            if line_idx > 0 {
                end_word(&mut tokens, &mut word, &mut word_width, &mut word_is_link);
                tokens.push(WrapToken::Break);
            }
            let segment = segment.strip_suffix('\r').unwrap_or(segment);
            for g in segment.graphemes(true) {
                let width = grapheme_width(g);
                if g.chars().all(char::is_whitespace) {
                    end_word(&mut tokens, &mut word, &mut word_width, &mut word_is_link);
                    match tokens.last_mut() {
                        Some(WrapToken::Space {
                            text,
                            style,
                            width: space_width,
                        }) if *style == run.style => {
                            text.push_str(g);
                            *space_width = space_width.saturating_add(width);
                        }
                        _ => tokens.push(WrapToken::Space {
                            text: g.to_owned(),
                            style: run.style,
                            width,
                        }),
                    }
                    continue;
                }
                match word.last_mut() {
                    Some((text, style)) if *style == run.style => text.push_str(g),
                    _ => word.push((g.to_owned(), run.style)),
                }
                word_width = word_width.saturating_add(width);
                word_is_link |= run.link.is_some();
            }
        }
    }
    end_word(&mut tokens, &mut word, &mut word_width, &mut word_is_link);
    tokens
}

/// Wraps styled runs into Ratatui `Line`s. A word is everything between two spaces, whatever
/// its styling, so a chip or code span never parts from the punctuation that touches it; only
/// a word wider than a whole line is split, and then between grapheme clusters.
pub fn wrap_styled_runs(
    runs: &[StyledRun],
    max_width: usize,
    first_prefix: Vec<Span<'static>>,
    cont_prefix: Vec<Span<'static>>,
) -> Vec<Line<'static>> {
    let prefix_width = |prefix: &[Span<'static>]| -> usize {
        prefix
            .iter()
            .map(|span| display_width(span.content.as_ref()))
            .sum()
    };
    let cont_prefix_w = prefix_width(&cont_prefix);
    let total_width = max_width.max(1);
    let fresh_budget = total_width.saturating_sub(cont_prefix_w).max(1);

    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut line_start = prefix_width(&first_prefix);
    let mut cur_width = line_start;
    let mut cur_spans = first_prefix;
    let mut held_space: Option<(String, Style, usize)> = None;

    let push_span = |spans: &mut Vec<Span<'static>>, text: &str, style: Style| {
        if let Some(last) = spans.last_mut() {
            if last.style == style {
                let mut combined = last.content.as_ref().to_owned();
                combined.push_str(text);
                last.content = combined.into();
                return;
            }
        }
        spans.push(Span::styled(text.to_owned(), style));
    };

    for token in wrap_tokens(runs) {
        match token {
            WrapToken::Break => {
                held_space = None;
                lines.push(Line::from(std::mem::replace(
                    &mut cur_spans,
                    cont_prefix.clone(),
                )));
                cur_width = cont_prefix_w;
                line_start = cont_prefix_w;
            }
            WrapToken::Space { text, style, width } => {
                let leading = cur_width == line_start;
                if !leading || lines.is_empty() {
                    held_space = Some((text, style, width));
                }
            }
            WrapToken::Word {
                pieces,
                width,
                keep_whole,
            } => {
                let space_w = held_space.as_ref().map_or(0, |(_, _, w)| *w);
                if cur_width.saturating_add(space_w).saturating_add(width) <= total_width {
                    if let Some((text, style, w)) = held_space.take() {
                        push_span(&mut cur_spans, &text, style);
                        cur_width = cur_width.saturating_add(w);
                    }
                    for (text, style) in &pieces {
                        push_span(&mut cur_spans, text, *style);
                    }
                    cur_width = cur_width.saturating_add(width);
                    continue;
                }

                held_space = None;
                let has_content = cur_width > line_start;
                if has_content && (width <= fresh_budget || keep_whole) {
                    lines.push(Line::from(std::mem::replace(
                        &mut cur_spans,
                        cont_prefix.clone(),
                    )));
                    cur_width = cont_prefix_w;
                    line_start = cont_prefix_w;
                    if width <= fresh_budget {
                        for (text, style) in &pieces {
                            push_span(&mut cur_spans, text, *style);
                        }
                        cur_width = cur_width.saturating_add(width);
                        continue;
                    }
                }

                for (text, style) in &pieces {
                    for g in text.graphemes(true) {
                        let gw = grapheme_width(g);
                        if cur_width > line_start && cur_width.saturating_add(gw) > total_width {
                            lines.push(Line::from(std::mem::replace(
                                &mut cur_spans,
                                cont_prefix.clone(),
                            )));
                            cur_width = cont_prefix_w;
                            line_start = cont_prefix_w;
                        }
                        push_span(&mut cur_spans, g, *style);
                        cur_width = cur_width.saturating_add(gw);
                    }
                }
            }
        }
    }

    lines.push(Line::from(cur_spans));
    lines
}

/// Terminal display width of a rendered line.
/// Breaks one line of code into rows no wider than `max_width`. A row breaks after its last
/// space when that is past its middle, else between any two characters, and later rows keep
/// the line's own indent.
pub fn wrap_code_spans(spans: Vec<Span<'static>>, max_width: usize) -> Vec<Vec<Span<'static>>> {
    let max_width = max_width.max(4);
    let total: usize = spans
        .iter()
        .map(|span| display_width(span.content.as_ref()))
        .sum();
    if total <= max_width {
        return vec![spans];
    }
    let cells: Vec<(String, Style, usize)> = spans
        .iter()
        .flat_map(|span| {
            span.content
                .as_ref()
                .graphemes(true)
                .map(|grapheme| (grapheme.to_owned(), span.style, grapheme_width(grapheme)))
        })
        .collect();
    let indent = cells
        .iter()
        .take_while(|cell| cell.0 == " ")
        .count()
        .min(max_width / 2);
    let indented = || vec![(" ".to_owned(), Style::default(), 1usize); indent];
    let width_of = |row: &[(String, Style, usize)]| row.iter().map(|cell| cell.2).sum::<usize>();

    let mut rows: Vec<Vec<(String, Style, usize)>> = Vec::new();
    let mut row: Vec<(String, Style, usize)> = Vec::new();
    for cell in cells {
        if width_of(&row) + cell.2 > max_width {
            let cut = row
                .iter()
                .rposition(|held| held.0 == " ")
                .filter(|at| at * 2 >= row.len());
            let tail = cut.map_or_else(Vec::new, |at| row.split_off(at + 1));
            rows.push(std::mem::replace(&mut row, indented()));
            row.extend(tail);
            if width_of(&row) + cell.2 > max_width {
                rows.push(std::mem::replace(&mut row, indented()));
            }
        }
        row.push(cell);
    }
    rows.push(row);

    rows.into_iter()
        .map(|row| {
            let mut out: Vec<Span<'static>> = Vec::new();
            for (text, style, _) in row {
                match out.last_mut() {
                    Some(last) if last.style == style => last.content.to_mut().push_str(&text),
                    _ => out.push(Span::styled(text, style)),
                }
            }
            out
        })
        .collect()
}

/// Shortens from the front and keeps the end: for a path, where the file's name matters most.
/// The cut falls at a folder's start when one begins in the first half of what fits.
pub fn truncate_start(text: &str, max_width: usize) -> String {
    if display_width(text) <= max_width {
        return text.to_owned();
    }
    if max_width == 0 {
        return String::new();
    }
    let mut kept: Vec<&str> = Vec::new();
    let mut used = 1usize;
    for grapheme in text.graphemes(true).rev() {
        let width = grapheme_width(grapheme);
        if used + width > max_width {
            break;
        }
        kept.push(grapheme);
        used += width;
    }
    kept.reverse();
    let tail = kept.concat();
    let from_folder = tail
        .find('/')
        .filter(|slash| slash * 2 <= tail.len())
        .and_then(|slash| tail.get(slash..));
    format!("…{}", from_folder.unwrap_or(&tail))
}

pub fn line_width(line: &Line<'_>) -> usize {
    line.spans
        .iter()
        .map(|span| display_width(span.content.as_ref()))
        .sum()
}

/// Cuts a rendered line short so it ends in `…` within `max_width` cells.
pub fn clip_line(line: Line<'static>, max_width: usize, ellipsis: Style) -> Line<'static> {
    let budget = max_width.saturating_sub(1);
    let mut used = 0usize;
    let mut spans: Vec<Span<'static>> = Vec::with_capacity(line.spans.len() + 1);
    for span in line.spans {
        let remaining = budget.saturating_sub(used);
        if remaining == 0 {
            break;
        }
        let text = truncate_plain(span.content.as_ref(), remaining);
        used = used.saturating_add(display_width(&text));
        spans.push(Span::styled(text, span.style));
    }
    if let Some(last) = spans.last_mut() {
        last.content = last.content.trim_end().to_owned().into();
    }
    spans.push(Span::styled("…".to_owned(), ellipsis));
    Line::from(spans)
}

/// Clears any 2-cell wide glyph whose trailing cell would spill past the right border of
/// `area`, preventing wide-glyph ghost artifacts on narrow terminals and pane boundaries.
pub fn clear_clipped_wide_cells(buf: &mut Buffer, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let last_x = area.x.saturating_add(area.width.saturating_sub(1));
    let end_y = area.y.saturating_add(area.height);
    for y in area.y..end_y {
        if let Some(cell) = buf.cell_mut((last_x, y)) {
            if display_width(cell.symbol()) > 1 {
                cell.set_symbol(" ");
            }
        }
    }
}

/// Formats an OSC 8 hyperlink sequence for terminals that support clickable links.
pub fn osc8_hyperlink(url: &str, label: &str) -> String {
    format!("\x1b]8;;{url}\x07{label}\x1b]8;;\x07")
}

/// Reserves column widths safely via checked subtraction, falling back cleanly on narrow screens.
pub fn checked_remaining(total: usize, used: &[usize]) -> Option<usize> {
    let mut rem = total;
    for &u in used {
        rem = rem.checked_sub(u)?;
    }
    Some(rem)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_and_truncation_handle_cjk_and_emoji_safely() {
        assert_eq!(display_width("hello"), 5);
        assert_eq!(display_width("日本語"), 6);
        assert_eq!(display_width("👨‍👩‍👧‍👦"), 2);
        assert_eq!(truncate_ellipsis("日本語テスト", 5), "日本…");
        assert_eq!(truncate_ellipsis("hello", 5), "hello");
        assert_eq!(truncate_ellipsis("hello", 1), "…");
        assert_eq!(truncate_ellipsis("hello", 0), "");
    }

    #[test]
    fn adaptive_wrap_preserves_urls_intact_when_fitting() {
        let text = "Check https://docs.sikemux.com/guides/cli-tui for details";
        let wrapped = wrap_plain_adaptive(text, 44);
        assert!(
            wrapped
                .iter()
                .any(|line| line.contains("https://docs.sikemux.com/guides/cli-tui")),
            "URL should stay intact on its own line: {wrapped:?}"
        );
    }

    #[test]
    fn checked_remaining_guards_underflow() {
        assert_eq!(checked_remaining(60, &[20, 25]), Some(15));
        assert_eq!(checked_remaining(60, &[40, 25]), None);
    }
}
