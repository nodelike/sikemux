//! Syntax highlighting powered by workspace `textmate-highlight` and the shared
//! Shiki TextMate bundle (`app/assets/syntax.json` + `grammars.bin`), cached per code block.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use ratatui::style::{Modifier, Style};
use ratatui::text::Span;
use textmate_highlight::{Library, Styles};

use crate::theme::TuiTheme;

static INDEX: &[u8] = include_bytes!("../../../app/assets/syntax.json");
static GRAMMARS: &[u8] = include_bytes!("../../../app/assets/grammars.bin");

const MAX_LINE_LEN: usize = 1_500;
const MAX_BLOCK_BYTES: usize = 64 * 1024;
const MAX_CACHE_ENTRIES: usize = 128;

struct SharedSyntax {
    library: Library,
    styles: Styles,
    roles: Vec<String>,
}

fn shared() -> Option<&'static SharedSyntax> {
    static SHARED: OnceLock<Option<SharedSyntax>> = OnceLock::new();
    SHARED
        .get_or_init(|| {
            let library = Library::new(INDEX, GRAMMARS).ok()?;
            let styles = Styles::new(library.theme_rules());
            let roles = styles.roles().to_vec();
            Some(SharedSyntax {
                library,
                styles,
                roles,
            })
        })
        .as_ref()
}

type CachedLines = Vec<Vec<(String, Option<String>, bool, bool)>>;

fn cache() -> &'static Mutex<HashMap<(String, String), CachedLines>> {
    static CACHE: OnceLock<Mutex<HashMap<(String, String), CachedLines>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Highlights `code` in `language` into colored Ratatui spans per line.
/// Falls back cleanly to plain lines when `no_color` is set or the grammar is unavailable.
pub fn highlight_lines(
    language: Option<&str>,
    code: &str,
    theme: &TuiTheme,
) -> Vec<Vec<Span<'static>>> {
    let raw_lines: Vec<&str> = code
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();

    if theme.no_color || code.len() > MAX_BLOCK_BYTES {
        return plain_lines(&raw_lines, theme);
    }
    let Some(lang) = language.map(str::trim).filter(|l| !l.is_empty()) else {
        return plain_lines(&raw_lines, theme);
    };

    let key = (lang.to_ascii_lowercase(), code.to_owned());
    if let Ok(guard) = cache().lock() {
        if let Some(hit) = guard.get(&key) {
            return realize(hit, theme);
        }
    }

    let Some(shared) = shared() else {
        return plain_lines(&raw_lines, theme);
    };

    let Some(tokenized) = textmate_highlight::highlight(
        &shared.library,
        &shared.styles,
        &key.0,
        code,
        Some(MAX_LINE_LEN),
    ) else {
        return plain_lines(&raw_lines, theme);
    };

    let mut out: CachedLines = Vec::with_capacity(raw_lines.len());
    for (idx, line_str) in raw_lines.iter().enumerate() {
        let mut pieces = Vec::new();
        let spans = tokenized.get(idx);
        let mut cursor = 0usize;
        if let Some(spans) = spans {
            for span in spans {
                let start = (span.start as usize).min(line_str.len());
                let end = (span.end as usize).min(line_str.len());
                if start > cursor {
                    if let Some(gap) = line_str.get(cursor..start) {
                        pieces.push((gap.to_owned(), None, false, false));
                    }
                }
                if end > start {
                    if let Some(slice) = line_str.get(start..end) {
                        let role = span
                            .style
                            .role
                            .and_then(|r| shared.roles.get(r as usize))
                            .cloned();
                        pieces.push((slice.to_owned(), role, span.style.bold, span.style.italic));
                    }
                }
                cursor = cursor.max(end);
            }
        }
        if cursor < line_str.len() {
            if let Some(tail) = line_str.get(cursor..) {
                pieces.push((tail.to_owned(), None, false, false));
            }
        }
        if pieces.is_empty() {
            pieces.push((String::new(), None, false, false));
        }
        out.push(pieces);
    }

    let rendered = realize(&out, theme);
    if let Ok(mut guard) = cache().lock() {
        if guard.len() >= MAX_CACHE_ENTRIES {
            guard.clear();
        }
        guard.insert(key, out);
    }
    rendered
}

fn plain_lines(lines: &[&str], theme: &TuiTheme) -> Vec<Vec<Span<'static>>> {
    lines
        .iter()
        .map(|l| vec![Span::styled((*l).to_owned(), theme.text())])
        .collect()
}

fn realize(cached: &CachedLines, theme: &TuiTheme) -> Vec<Vec<Span<'static>>> {
    cached
        .iter()
        .map(|line| {
            line.iter()
                .map(|(text, role, bold, italic)| {
                    let fg = role
                        .as_deref()
                        .map_or(theme.text_primary, |r| theme.highlight_color(r));
                    let mut style = Style::default().fg(fg);
                    if *bold {
                        style = style.add_modifier(Modifier::BOLD);
                    }
                    if *italic {
                        style = style.add_modifier(Modifier::ITALIC);
                    }
                    Span::styled(text.clone(), style)
                })
                .collect()
        })
        .collect()
}
