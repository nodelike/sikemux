//! CommonMark only lets ordered lists starting at `1.` interrupt a paragraph, so a continued
//! numbered list after a heading/label line without a blank line (such as `**B. ...:**\n9. ...`)
//! gets absorbed as flat paragraph text. Separate such lists before parsing while leaving wrapped
//! prose years, code blocks and inline code untouched.

use crate::delimiters::{find_code_span_end, Moved};
use crate::fences;

#[derive(Clone, Copy)]
struct ListFrame {
    quote_depth: usize,
    parent_content: usize,
    content_indent: usize,
    ordered_delim: Option<u8>,
}

#[derive(Clone, Copy)]
struct PrevParagraph<'a> {
    quote_depth: usize,
    content: &'a str,
}

#[derive(Clone, Copy)]
struct OrderedMarker {
    num: u64,
    delim: u8,
    width: usize,
    has_content: bool,
}

/// `text` with a blank line inserted before continued ordered lists (`N >= 2`) that immediately
/// follow a paragraph line, and where each byte of the result came from in `text`; `None` when
/// nothing needed changing.
pub(crate) fn separate_continued_lists(text: &str) -> Option<(String, Moved)> {
    if !text.contains('\n') {
        return None;
    }

    let mut out: Option<String> = None;
    let mut moved = Moved::default();
    let mut fence: Option<(u8, usize, usize)> = None;
    let mut display_math: Option<usize> = None;
    let mut blank_before = true;
    let mut in_indented = false;
    let mut lists: Vec<ListFrame> = Vec::new();
    let mut prev_paragraph: Option<PrevParagraph<'_>> = None;
    let mut inline_code_end = 0usize;
    let mut at = 0usize;

    for raw_line in text.split_inclusive('\n') {
        let line_end = at + raw_line.len();
        let line_body = raw_line.strip_suffix('\n').unwrap_or(raw_line);
        let line_body = line_body.strip_suffix('\r').unwrap_or(line_body);
        let (quote_depth, quote_prefix_len, quoted) = strip_quotes_with_prefix(line_body);

        if let Some((mark, width, fence_quotes)) = fence {
            if quote_depth >= fence_quotes {
                if let Some(after) = strip_n_quotes(line_body, fence_quotes) {
                    if fences::closes(after, mark, width) {
                        fence = None;
                        blank_before = false;
                        in_indented = false;
                        prev_paragraph = None;
                        inline_code_end = 0;
                    }
                }
                push_raw(&mut out, raw_line);
                at = line_end;
                continue;
            }
            fence = None;
            prev_paragraph = None;
            inline_code_end = 0;
        }

        if quoted.trim().is_empty() {
            blank_before = true;
            in_indented = false;
            display_math = None;
            prev_paragraph = None;
            inline_code_end = 0;
            while lists.last().is_some_and(|f| f.quote_depth > quote_depth) {
                lists.pop();
            }
            push_raw(&mut out, raw_line);
            at = line_end;
            continue;
        }

        if let Some(math_quotes) = display_math {
            if quote_depth >= math_quotes {
                if let Some(after) = strip_n_quotes(line_body, math_quotes) {
                    if after.trim() == "$$" {
                        display_math = None;
                        blank_before = false;
                        prev_paragraph = None;
                        inline_code_end = 0;
                    }
                }
                push_raw(&mut out, raw_line);
                at = line_end;
                continue;
            }
            display_math = None;
            prev_paragraph = None;
            inline_code_end = 0;
        }

        while lists.last().is_some_and(|f| f.quote_depth > quote_depth) {
            lists.pop();
        }

        let indent = fences::indent_of(quoted);
        let trimmed = quoted.trim_start_matches([' ', '\t']);
        let trimmed_at = at + quote_prefix_len + (quoted.len() - trimmed.len());

        if in_indented {
            let base = current_parent_content(&lists, quote_depth);
            if indent >= base + 4 {
                blank_before = false;
                prev_paragraph = None;
                inline_code_end = 0;
                push_raw(&mut out, raw_line);
                at = line_end;
                continue;
            }
            in_indented = false;
        } else if blank_before {
            let code_base = lists
                .iter()
                .rev()
                .take_while(|f| f.quote_depth == quote_depth)
                .find(|f| f.content_indent <= indent)
                .map_or(0, |f| f.content_indent);
            if indent >= code_base + 4 {
                while lists
                    .last()
                    .is_some_and(|f| f.quote_depth == quote_depth && f.content_indent > indent)
                {
                    lists.pop();
                }
                in_indented = true;
                blank_before = false;
                prev_paragraph = None;
                inline_code_end = 0;
                push_raw(&mut out, raw_line);
                at = line_end;
                continue;
            }
        }

        let block_base = if blank_before {
            lists
                .iter()
                .rev()
                .take_while(|f| f.quote_depth == quote_depth)
                .find(|f| f.content_indent <= indent)
                .map_or(0, |f| f.content_indent)
        } else {
            current_parent_content(&lists, quote_depth)
        };

        if indent <= block_base + 3 {
            if let Some((mark, width)) = fences::fence_of(trimmed) {
                pop_closed_lists(&mut lists, quote_depth, indent);
                fence = Some((mark, width, quote_depth));
                blank_before = false;
                prev_paragraph = None;
                inline_code_end = 0;
                push_raw(&mut out, raw_line);
                at = line_end;
                continue;
            }
            if trimmed.trim_end() == "$$" {
                pop_closed_lists(&mut lists, quote_depth, indent);
                display_math = Some(quote_depth);
                blank_before = false;
                prev_paragraph = None;
                inline_code_end = 0;
                push_raw(&mut out, raw_line);
                at = line_end;
                continue;
            }
            if is_atx_heading(trimmed)
                || is_thematic_break(trimmed)
                || (prev_paragraph.is_some() && is_setext_underline(trimmed))
            {
                pop_closed_lists(&mut lists, quote_depth, indent);
                blank_before = false;
                prev_paragraph = None;
                inline_code_end = 0;
                push_raw(&mut out, raw_line);
                at = line_end;
                continue;
            }
        }

        if let Some(marker) = parse_ordered_marker(trimmed) {
            if let Some(match_idx) =
                matching_open_list(&lists, quote_depth, indent, Some(marker.delim))
            {
                lists.truncate(match_idx + 1);
                if let Some(frame) = lists.last_mut() {
                    frame.content_indent = indent + marker.width;
                }
                let after_len = marker.width.min(trimmed.len());
                let after = trimmed.get(after_len..).unwrap_or_default();
                let after_at = trimmed_at + after_len;
                update_item_content(
                    text,
                    after,
                    after_at,
                    line_end,
                    quote_depth,
                    &mut fence,
                    &mut prev_paragraph,
                    &mut inline_code_end,
                );
                blank_before = false;
                push_raw(&mut out, raw_line);
                at = line_end;
                continue;
            }

            let new_parent = parent_for_new_list(&lists, quote_depth, indent);
            if indent <= new_parent + 3 {
                let starts_naturally = blank_before
                    || prev_paragraph.is_none()
                    || (marker.num == 1 && marker.has_content);
                if starts_naturally {
                    pop_for_new_list(&mut lists, quote_depth, indent);
                    lists.push(ListFrame {
                        quote_depth,
                        parent_content: new_parent,
                        content_indent: indent + marker.width,
                        ordered_delim: Some(marker.delim),
                    });
                    let after_len = marker.width.min(trimmed.len());
                    let after = trimmed.get(after_len..).unwrap_or_default();
                    let after_at = trimmed_at + after_len;
                    update_item_content(
                        text,
                        after,
                        after_at,
                        line_end,
                        quote_depth,
                        &mut fence,
                        &mut prev_paragraph,
                        &mut inline_code_end,
                    );
                    blank_before = false;
                    push_raw(&mut out, raw_line);
                    at = line_end;
                    continue;
                }

                if marker.num >= 2 && marker.has_content && at >= inline_code_end {
                    let prev = prev_paragraph;
                    let is_label = marker.num <= 999
                        && prev.is_some_and(|p| {
                            p.quote_depth == quote_depth && ends_like_label(p.content)
                        });
                    let is_run = is_label
                        || starts_sequential_run(
                            text,
                            at,
                            line_end,
                            quote_depth,
                            new_parent,
                            marker.num,
                            marker.delim,
                        );
                    if is_run {
                        let buf = out.get_or_insert_with(|| {
                            let mut buf = String::with_capacity(text.len() + 16);
                            buf.push_str(text.get(..at).unwrap_or_default());
                            buf
                        });
                        if quote_depth > 0 {
                            buf.push_str(line_body.get(..quote_prefix_len).unwrap_or_default());
                        }
                        buf.push('\n');
                        moved.shift(buf.len(), at);

                        pop_for_new_list(&mut lists, quote_depth, indent);
                        lists.push(ListFrame {
                            quote_depth,
                            parent_content: new_parent,
                            content_indent: indent + marker.width,
                            ordered_delim: Some(marker.delim),
                        });
                        let after_len = marker.width.min(trimmed.len());
                        let after = trimmed.get(after_len..).unwrap_or_default();
                        let after_at = trimmed_at + after_len;
                        update_item_content(
                            text,
                            after,
                            after_at,
                            line_end,
                            quote_depth,
                            &mut fence,
                            &mut prev_paragraph,
                            &mut inline_code_end,
                        );
                        blank_before = false;
                        push_raw(&mut out, raw_line);
                        at = line_end;
                        continue;
                    }
                }
            }
        } else if let Some((width, has_content)) = parse_unordered_marker(trimmed) {
            if let Some(match_idx) = matching_open_list(&lists, quote_depth, indent, None) {
                lists.truncate(match_idx + 1);
                if let Some(frame) = lists.last_mut() {
                    frame.content_indent = indent + width;
                }
                let after_len = width.min(trimmed.len());
                let after = trimmed.get(after_len..).unwrap_or_default();
                let after_at = trimmed_at + after_len;
                update_item_content(
                    text,
                    after,
                    after_at,
                    line_end,
                    quote_depth,
                    &mut fence,
                    &mut prev_paragraph,
                    &mut inline_code_end,
                );
                blank_before = false;
                push_raw(&mut out, raw_line);
                at = line_end;
                continue;
            }

            let new_parent = parent_for_new_list(&lists, quote_depth, indent);
            if indent <= new_parent + 3 && (blank_before || prev_paragraph.is_none() || has_content)
            {
                pop_for_new_list(&mut lists, quote_depth, indent);
                lists.push(ListFrame {
                    quote_depth,
                    parent_content: new_parent,
                    content_indent: indent + width,
                    ordered_delim: None,
                });
                let after_len = width.min(trimmed.len());
                let after = trimmed.get(after_len..).unwrap_or_default();
                let after_at = trimmed_at + after_len;
                update_item_content(
                    text,
                    after,
                    after_at,
                    line_end,
                    quote_depth,
                    &mut fence,
                    &mut prev_paragraph,
                    &mut inline_code_end,
                );
                blank_before = false;
                push_raw(&mut out, raw_line);
                at = line_end;
                continue;
            }
        }

        if blank_before {
            pop_closed_lists(&mut lists, quote_depth, indent);
        }
        let content_at = at + quote_prefix_len;
        inline_code_end = advance_inline_code(text, content_at, line_end, inline_code_end);
        prev_paragraph = Some(PrevParagraph {
            quote_depth,
            content: quoted,
        });
        blank_before = false;
        push_raw(&mut out, raw_line);
        at = line_end;
    }

    out.filter(|_| moved.any()).map(|out| (out, moved))
}

fn push_raw(out: &mut Option<String>, raw_line: &str) {
    if let Some(buf) = out {
        buf.push_str(raw_line);
    }
}

fn current_parent_content(lists: &[ListFrame], quote_depth: usize) -> usize {
    lists
        .last()
        .filter(|f| f.quote_depth == quote_depth)
        .map_or(0, |f| f.content_indent)
}

fn pop_closed_lists(lists: &mut Vec<ListFrame>, quote_depth: usize, indent: usize) {
    while lists
        .last()
        .is_some_and(|f| f.quote_depth == quote_depth && indent < f.content_indent)
    {
        lists.pop();
    }
}

fn matching_open_list(
    lists: &[ListFrame],
    quote_depth: usize,
    indent: usize,
    ordered_delim: Option<u8>,
) -> Option<usize> {
    for (idx, frame) in lists.iter().enumerate().rev() {
        if frame.quote_depth != quote_depth {
            break;
        }
        if indent >= frame.content_indent {
            return None;
        }
        if indent >= frame.parent_content && indent <= frame.parent_content + 3 {
            return (frame.ordered_delim == ordered_delim).then_some(idx);
        }
    }
    None
}

fn parent_for_new_list(lists: &[ListFrame], quote_depth: usize, indent: usize) -> usize {
    lists
        .iter()
        .rev()
        .take_while(|f| f.quote_depth == quote_depth)
        .find(|f| indent >= f.content_indent)
        .map_or(0, |f| f.content_indent)
}

fn pop_for_new_list(lists: &mut Vec<ListFrame>, quote_depth: usize, indent: usize) {
    while lists
        .last()
        .is_some_and(|f| f.quote_depth == quote_depth && indent < f.content_indent)
    {
        lists.pop();
    }
}

#[allow(clippy::too_many_arguments)]
fn update_item_content<'a>(
    text: &str,
    after: &'a str,
    after_at: usize,
    line_end: usize,
    quote_depth: usize,
    fence: &mut Option<(u8, usize, usize)>,
    prev_paragraph: &mut Option<PrevParagraph<'a>>,
    inline_code_end: &mut usize,
) {
    let trimmed = after.trim_start_matches([' ', '\t']);
    if let Some((mark, width)) = fences::fence_of(trimmed) {
        *fence = Some((mark, width, quote_depth));
        *prev_paragraph = None;
        *inline_code_end = 0;
        return;
    }
    if trimmed.is_empty() || is_atx_heading(trimmed) || is_thematic_break(trimmed) {
        *prev_paragraph = None;
        *inline_code_end = 0;
        return;
    }
    *inline_code_end = advance_inline_code(text, after_at, line_end, 0);
    *prev_paragraph = Some(PrevParagraph {
        quote_depth,
        content: after,
    });
}

fn advance_inline_code(text: &str, from: usize, line_end: usize, mut code_end: usize) -> usize {
    let bytes = text.as_bytes();
    let mut pos = from.max(code_end);
    while pos < line_end {
        let Some(&b) = bytes.get(pos) else {
            break;
        };
        if b == b'\\' {
            if bytes.get(pos + 1).is_some_and(u8::is_ascii_punctuation) {
                pos += 2;
            } else {
                pos += 1;
            }
            continue;
        }
        if b == b'`' {
            let run = bytes
                .get(pos..)
                .map_or(1, |rest| rest.iter().take_while(|&&c| c == b'`').count());
            if let Some(end) = find_code_span_end(text, pos, run) {
                if end > line_end {
                    return end;
                }
                code_end = end;
                pos = end;
                continue;
            }
            pos += run;
            continue;
        }
        pos += 1;
    }
    if code_end > line_end {
        code_end
    } else {
        0
    }
}

fn starts_sequential_run(
    text: &str,
    item_start: usize,
    after_first_line: usize,
    quote_depth: usize,
    parent_content: usize,
    num: u64,
    delim: u8,
) -> bool {
    let Some(expected) = num.checked_add(1) else {
        return false;
    };
    let mut code_end = advance_inline_code(text, item_start, after_first_line, 0);
    let mut at = after_first_line;
    for raw_line in text
        .get(after_first_line..)
        .unwrap_or_default()
        .split_inclusive('\n')
    {
        let line_end = at + raw_line.len();
        let line_body = raw_line.strip_suffix('\n').unwrap_or(raw_line);
        let line_body = line_body.strip_suffix('\r').unwrap_or(line_body);
        let (qd, _, quoted) = strip_quotes_with_prefix(line_body);
        if qd != quote_depth || quoted.trim().is_empty() {
            return false;
        }
        if at < code_end {
            code_end = advance_inline_code(text, at, line_end, code_end);
            at = line_end;
            continue;
        }
        let indent = fences::indent_of(quoted);
        let trimmed = quoted.trim_start_matches([' ', '\t']);
        if indent >= parent_content && indent <= parent_content + 3 {
            if let Some(next) = parse_ordered_marker(trimmed) {
                return next.has_content && next.delim == delim && next.num == expected;
            }
            if fences::fence_of(trimmed).is_some()
                || is_atx_heading(trimmed)
                || is_thematic_break(trimmed)
                || trimmed.trim_end() == "$$"
                || parse_unordered_marker(trimmed).is_some()
            {
                return false;
            }
        } else if indent < parent_content
            && (fences::fence_of(trimmed).is_some()
                || is_atx_heading(trimmed)
                || is_thematic_break(trimmed)
                || parse_unordered_marker(trimmed).is_some()
                || parse_ordered_marker(trimmed).is_some())
        {
            return false;
        }
        code_end = advance_inline_code(text, at, line_end, code_end);
        at = line_end;
    }
    false
}

fn ends_like_label(line: &str) -> bool {
    let trimmed = line.trim_end();
    let stripped = trimmed.trim_end_matches(['*', '_']);
    stripped.len() > 1 && stripped.ends_with(':') && !stripped.ends_with("::")
}

fn strip_quotes_with_prefix(line: &str) -> (usize, usize, &str) {
    let mut depth = 0;
    let mut rest = line;
    loop {
        let spaces = rest.bytes().take_while(|&b| b == b' ').count();
        if spaces > 3 {
            break;
        }
        let Some(after) = rest.get(spaces..).and_then(|s| s.strip_prefix('>')) else {
            break;
        };
        depth += 1;
        rest = after.strip_prefix(' ').unwrap_or(after);
    }
    let prefix_len = line.len() - rest.len();
    (depth, prefix_len, rest)
}

fn strip_n_quotes(mut line: &str, count: usize) -> Option<&str> {
    for _ in 0..count {
        let spaces = line.bytes().take_while(|&b| b == b' ').count();
        if spaces > 3 {
            return None;
        }
        let after = line.get(spaces..)?.strip_prefix('>')?;
        line = after.strip_prefix(' ').unwrap_or(after);
    }
    Some(line)
}

fn parse_ordered_marker(rest: &str) -> Option<OrderedMarker> {
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if !(1..=9).contains(&digits) {
        return None;
    }
    let delim = *rest.as_bytes().get(digits)?;
    if !matches!(delim, b'.' | b')') {
        return None;
    }
    let marker = digits + 1;
    let after = rest.get(marker..)?;
    let spaces = after.bytes().take_while(|&b| b == b' ').count();
    let has_tab = after.as_bytes().first() == Some(&b'\t');
    let width = if has_tab {
        marker + 1
    } else {
        match spaces {
            0 if !after.trim().is_empty() => return None,
            1..=4 => marker + spaces,
            _ => marker + 1,
        }
    };
    let num = rest.get(..digits)?.parse::<u64>().ok()?;
    Some(OrderedMarker {
        num,
        delim,
        width,
        has_content: !after.trim().is_empty(),
    })
}

fn parse_unordered_marker(rest: &str) -> Option<(usize, bool)> {
    let first = *rest.as_bytes().first()?;
    if !matches!(first, b'-' | b'*' | b'+') {
        return None;
    }
    let after = rest.get(1..)?;
    let spaces = after.bytes().take_while(|&b| b == b' ').count();
    let has_tab = after.as_bytes().first() == Some(&b'\t');
    let width = if has_tab {
        2
    } else {
        match spaces {
            0 if !after.trim().is_empty() => return None,
            1..=4 => 1 + spaces,
            _ => 2,
        }
    };
    Some((width, !after.trim().is_empty()))
}

fn is_atx_heading(trimmed: &str) -> bool {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    (1..=6).contains(&hashes)
        && trimmed
            .as_bytes()
            .get(hashes)
            .is_none_or(|&b| matches!(b, b' ' | b'\t'))
}

fn is_thematic_break(trimmed: &str) -> bool {
    let Some(&mark) = trimmed
        .as_bytes()
        .first()
        .filter(|b| matches!(b, b'-' | b'*' | b'_'))
    else {
        return false;
    };
    let mut count = 0usize;
    for b in trimmed.bytes() {
        if b == mark {
            count += 1;
        } else if !matches!(b, b' ' | b'\t') {
            return false;
        }
    }
    count >= 3
}

fn is_setext_underline(trimmed: &str) -> bool {
    let trimmed = trimmed.trim_end_matches([' ', '\t']);
    let Some(&mark) = trimmed
        .as_bytes()
        .first()
        .filter(|b| matches!(b, b'=' | b'-'))
    else {
        return false;
    };
    !trimmed.is_empty() && trimmed.bytes().all(|b| b == mark)
}
