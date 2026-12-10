//! Prepares math delimiters before markdown parsing: rewrites LaTeX's `\(…\)` and `\[…\]`
//! into dollar signs and escapes `$` signs that are currency or prose rather than math, leaving
//! code blocks, inline code, HTML and autolinks alone.

use crate::fences;

/// `text` ready for `pulldown_cmark` with `ENABLE_MATH`, and where each byte of the result came
/// from in `text`; `None` when nothing needed changing.
pub(crate) fn prepare_math(text: &str) -> Option<(String, Moved)> {
    if !text.contains('$') && !text.contains("\\(") && !text.contains("\\[") {
        return None;
    }

    let mut out = String::with_capacity(text.len());
    let mut moved = Moved::default();
    let mut fence: Option<(u8, usize, usize)> = None;
    let mut blank_before = true;
    let mut in_indented = false;
    let mut list_indent: Option<usize> = None;
    let mut at = 0;

    while let Some(rest) = text.get(at..).filter(|rest| !rest.is_empty()) {
        let line_start = at == 0 || text.as_bytes().get(at - 1) == Some(&b'\n');
        if line_start {
            let line_len = rest.find('\n').map_or(rest.len(), |end| end + 1);
            let line = rest.get(..line_len).unwrap_or(rest);
            let (quote_depth, quoted) = strip_quotes(line);

            if let Some((mark, width, fence_quotes)) = fence {
                if quote_depth >= fence_quotes {
                    if let Some(after_quotes) = strip_n_quotes(line, fence_quotes) {
                        if fences::closes(after_quotes, mark, width) {
                            fence = None;
                            blank_before = false;
                            in_indented = false;
                        }
                    }
                    out.push_str(line);
                    at += line_len;
                    continue;
                }
                fence = None;
            }

            if quoted.trim().is_empty() {
                blank_before = true;
                in_indented = false;
                out.push_str(line);
                at += line_len;
                continue;
            }

            if quote_depth > 0 {
                list_indent = None;
            }
            let indent = fences::indent_of(quoted);
            let threshold = list_indent.map_or(4, |li| li + 4);
            if (in_indented || blank_before) && indent >= threshold {
                in_indented = true;
                blank_before = false;
                out.push_str(line);
                at += line_len;
                continue;
            }

            in_indented = false;
            blank_before = false;
            let trimmed = quoted.trim_start_matches([' ', '\t']);
            if let Some(marker) = fences::list_marker(trimmed) {
                if indent < threshold {
                    list_indent = Some(indent + marker);
                    let after_marker = trimmed.get(marker..).unwrap_or_default();
                    if let Some((mark, width)) = fences::fence_of(after_marker) {
                        fence = Some((mark, width, quote_depth));
                        out.push_str(line);
                        at += line_len;
                        continue;
                    }
                }
            } else {
                if list_indent.is_some_and(|li| indent < li) {
                    list_indent = None;
                }
                if indent <= list_indent.unwrap_or(0) + 3 {
                    if let Some((mark, width)) = fences::fence_of(trimmed) {
                        fence = Some((mark, width, quote_depth));
                        out.push_str(line);
                        at += line_len;
                        continue;
                    }
                }
            }
        }

        let Some(&byte) = rest.as_bytes().first() else {
            break;
        };

        match byte {
            b'\n' => {
                out.push('\n');
                at += 1;
            }
            b'\\' => {
                let latex = if rest.starts_with("\\(") {
                    Some(("\\)", "$"))
                } else if rest.starts_with("\\[") {
                    Some(("\\]", "$$"))
                } else {
                    None
                };
                if let Some((closer, dollars)) = latex {
                    if let Some((math, end)) = find_latex_end(rest, closer) {
                        let (kept, lead) = match dollars {
                            "$" => (math.trim(), math.len() - math.trim_start().len()),
                            _ => (math, 0),
                        };
                        out.push_str(dollars);
                        moved.shift(out.len(), at + 2 + lead);
                        out.push_str(kept);
                        out.push_str(dollars);
                        at += 2 + end + 2;
                        moved.shift(out.len(), at);
                        continue;
                    }
                }
                if rest.as_bytes().get(1).is_some_and(u8::is_ascii_punctuation) {
                    out.push_str(rest.get(..2).unwrap_or("\\"));
                    at += 2;
                } else {
                    out.push('\\');
                    at += 1;
                }
            }
            b'`' => {
                let run = count_byte(rest, b'`');
                let end = find_code_span_end(text, at, run).unwrap_or(at + run);
                out.push_str(text.get(at..end).unwrap_or_default());
                at = end;
            }
            b'<' => {
                if let Some(end) = find_html_or_autolink_end(text, at) {
                    out.push_str(text.get(at..end).unwrap_or_default());
                    at = end;
                } else {
                    out.push('<');
                    at += 1;
                }
            }
            b'$' => {
                let run = count_byte(rest, b'$');
                if run == 2 {
                    if let Some(end) = find_display_math_end(text, at) {
                        out.push_str(text.get(at..end).unwrap_or_default());
                        at = end;
                    } else {
                        escape_dollars(&mut out, &mut moved, at, 2);
                        at += 2;
                    }
                } else if run == 1 && can_open_inline_math(text, at) {
                    if let Some(end) = find_inline_math_end(text, at) {
                        out.push_str(text.get(at..end).unwrap_or_default());
                        at = end;
                    } else {
                        escape_dollars(&mut out, &mut moved, at, 1);
                        at += 1;
                    }
                } else {
                    escape_dollars(&mut out, &mut moved, at, run);
                    at += run;
                }
            }
            _ => {
                let step = rest
                    .bytes()
                    .position(|b| matches!(b, b'\n' | b'\\' | b'`' | b'<' | b'$'))
                    .unwrap_or(rest.len());
                let step = step.max(rest.chars().next().map_or(1, char::len_utf8));
                out.push_str(rest.get(..step).unwrap_or_default());
                at += step;
            }
        }
    }

    moved.any().then_some((out, moved))
}

fn escape_dollars(out: &mut String, moved: &mut Moved, start: usize, count: usize) {
    for i in 0..count {
        out.push('\\');
        moved.shift(out.len(), start + i);
        out.push('$');
    }
}

fn count_byte(text: &str, target: u8) -> usize {
    text.bytes().take_while(|&b| b == target).count()
}

fn strip_quotes(mut line: &str) -> (usize, &str) {
    let mut depth = 0;
    loop {
        let spaces = line.bytes().take_while(|&b| b == b' ').count();
        if spaces > 3 {
            break;
        }
        let Some(after) = line.get(spaces..).and_then(|rest| rest.strip_prefix('>')) else {
            break;
        };
        depth += 1;
        line = after.strip_prefix(' ').unwrap_or(after);
    }
    (depth, line)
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

fn is_blank_line_break(text: &str, nl: usize) -> bool {
    let after = text.get(nl + 1..).unwrap_or_default();
    let (_, quoted) = strip_quotes(after);
    let trimmed = quoted.trim_start_matches([' ', '\t']);
    trimmed.starts_with('\n') || trimmed.starts_with("\r\n")
}

fn line_starts_fence(text: &str, nl: usize) -> bool {
    let after = text.get(nl + 1..).unwrap_or_default();
    let (_, quoted) = strip_quotes(after);
    let indent = fences::indent_of(quoted);
    indent <= 3 && fences::fence_of(quoted.trim_start_matches([' ', '\t'])).is_some()
}

fn find_latex_end<'a>(rest: &'a str, closer: &str) -> Option<(&'a str, usize)> {
    let inner = rest.get(2..)?;
    let end = inner.find(closer)?;
    let math = inner.get(..end)?;
    if math.trim().is_empty() {
        return None;
    }
    for (rel, _) in math.match_indices('\n') {
        if is_blank_line_break(math, rel) {
            return None;
        }
    }
    Some((math, end))
}

pub(crate) fn find_code_span_end(text: &str, at: usize, run: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut j = at + run;
    while let Some(&b) = bytes.get(j) {
        if b == b'\n' && is_blank_line_break(text, j) {
            return None;
        }
        if b == b'`' {
            let close = count_byte(text.get(j..).unwrap_or_default(), b'`');
            if close == run {
                return Some(j + close);
            }
            j += close;
            continue;
        }
        j += 1;
    }
    None
}

fn find_html_or_autolink_end(text: &str, at: usize) -> Option<usize> {
    let rest = text.get(at..)?;
    if rest.starts_with("<!--") {
        return rest.get(4..)?.find("-->").map(|end| at + 4 + end + 3);
    }
    let second = *rest.as_bytes().get(1)?;
    if !second.is_ascii_alphabetic() && !matches!(second, b'/' | b'!' | b'?') {
        return None;
    }
    let bytes = rest.as_bytes();
    let mut quote: Option<u8> = None;
    let mut unquoted_dollar = false;
    let mut j = 1;
    while let Some(&b) = bytes.get(j) {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            } else if b == b'\n' && is_blank_line_break(rest, j) {
                return None;
            }
            j += 1;
            continue;
        }
        match b {
            b'>' => {
                let inside = rest.get(1..j)?;
                let is_autolink = !inside.contains(char::is_whitespace)
                    && (inside.contains(':') || inside.contains('@'));
                if is_autolink || !unquoted_dollar {
                    return Some(at + j + 1);
                }
                return None;
            }
            b'"' | b'\'' => quote = Some(b),
            b'$' => unquoted_dollar = true,
            b'<' => return None,
            b'\n' if is_blank_line_break(rest, j) => return None,
            _ => {}
        }
        j += 1;
    }
    None
}

fn can_open_inline_math(text: &str, at: usize) -> bool {
    let Some(next) = text.get(at + 1..).and_then(|after| after.chars().next()) else {
        return false;
    };
    if next.is_whitespace() {
        return false;
    }
    let prev = text.get(..at).and_then(|before| before.chars().next_back());
    !prev.is_some_and(|c| c.is_ascii_alphanumeric())
}

fn can_close_inline_math(text: &str, at: usize) -> bool {
    let Some(prev) = text.get(..at).and_then(|before| before.chars().next_back()) else {
        return false;
    };
    if prev.is_whitespace() || prev == '(' {
        return false;
    }
    let next = text.get(at + 1..).and_then(|after| after.chars().next());
    if next.is_some_and(|c| c.is_ascii_digit()) {
        return false;
    }
    // `$` between opening/prefix punctuation and a word or command (`($x`, `**$x`, `:$HOME`)
    // is opening a token, not closing an earlier currency `$`.
    if next.is_some_and(|c| c.is_ascii_alphabetic() || c == '\\')
        && !prev.is_alphanumeric()
        && !matches!(prev, ')' | ']' | '}' | '!' | '\'' | '°' | '′')
    {
        return false;
    }
    true
}

fn find_inline_math_end(text: &str, at: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut brace_depth = 0usize;
    let mut j = at + 1;
    while let Some(&b) = bytes.get(j) {
        match b {
            b'\n' => {
                if is_blank_line_break(text, j) || line_starts_fence(text, j) {
                    return None;
                }
                j += 1;
            }
            b'\\' => {
                if bytes.get(j + 1).is_some_and(u8::is_ascii_punctuation) {
                    j += 2;
                } else {
                    j += 1;
                }
            }
            b'`' => {
                let run = count_byte(text.get(j..).unwrap_or_default(), b'`');
                if find_code_span_end(text, j, run).is_some() {
                    return None;
                }
                j += run;
            }
            b'{' => {
                brace_depth += 1;
                j += 1;
            }
            b'}' => {
                brace_depth = brace_depth.checked_sub(1)?;
                j += 1;
            }
            b'$' => {
                let run = count_byte(text.get(j..).unwrap_or_default(), b'$');
                if run > 1 {
                    return None;
                }
                if brace_depth > 0 {
                    j += 1;
                    continue;
                }
                if j > at + 1 && can_close_inline_math(text, j) {
                    return Some(j + 1);
                }
                return None;
            }
            _ => {
                j += text
                    .get(j..)
                    .and_then(|rest| rest.chars().next())
                    .map_or(1, char::len_utf8);
            }
        }
    }
    None
}

fn find_display_math_end(text: &str, at: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut brace_depth = 0usize;
    let mut j = at + 2;
    while let Some(&b) = bytes.get(j) {
        match b {
            b'\n' => {
                if is_blank_line_break(text, j) || line_starts_fence(text, j) {
                    return None;
                }
                j += 1;
            }
            b'\\' => {
                if bytes.get(j + 1).is_some_and(u8::is_ascii_punctuation) {
                    j += 2;
                } else {
                    j += 1;
                }
            }
            b'{' => {
                brace_depth += 1;
                j += 1;
            }
            b'}' => {
                brace_depth = brace_depth.checked_sub(1)?;
                j += 1;
            }
            b'$' => {
                let run = count_byte(text.get(j..).unwrap_or_default(), b'$');
                if run == 2 && brace_depth == 0 {
                    let inner = text.get(at + 2..j)?;
                    return (!inner.trim().is_empty()).then_some(j + 2);
                }
                if brace_depth == 0 {
                    return None;
                }
                j += run;
            }
            _ => {
                j += text
                    .get(j..)
                    .and_then(|rest| rest.chars().next())
                    .map_or(1, char::len_utf8);
            }
        }
    }
    None
}

/// Where the bytes of a rewritten text came from: from each byte named on, the byte of the
/// original it maps to, counting on from there.
#[derive(Default)]
pub(crate) struct Moved(Vec<(usize, usize)>);

impl Moved {
    pub(crate) fn shift(&mut self, written: usize, original: usize) {
        self.0.push((written, original));
    }

    pub(crate) fn any(&self) -> bool {
        !self.0.is_empty()
    }

    /// The byte of the original text the rewritten text's byte `at` came from.
    pub(crate) fn original(&self, at: usize) -> usize {
        let idx = self.0.partition_point(|(written, _)| *written <= at);
        match idx.checked_sub(1).and_then(|i| self.0.get(i)) {
            Some(&(written, original)) => original + (at - written),
            None => at,
        }
    }
}
