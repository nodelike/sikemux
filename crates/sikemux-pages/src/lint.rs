//! Fast, non-blocking readability and hygiene lints shared by `page_preview` and `.md` `page_show`.

use std::collections::HashSet;

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use serde::Serialize;

use crate::markdown_page::parse_frontmatter;

/// Unfolded word count above which `wallOfText` warns. Generous enough for thorough reports
/// while catching sprawling 2,000+ word dumps (Decision #936 / #1259).
pub const WALL_OF_TEXT_MIN_WORDS: usize = 2_000;

/// Minimum table column count that triggers `wideTable` (<= 4 columns stays readable on phones).
pub const WIDE_TABLE_MIN_COLUMNS: usize = 5;

/// Minimum distinct raw repo file paths in unfolded non-code-block prose before `codePathJargon`
/// warns.
pub const CODE_PATH_JARGON_MIN_DISTINCT: usize = 4;

const SAFE_EMAIL_DOMAINS: &[&str] = &[
    "example.com",
    "example.org",
    "example.net",
    "test.com",
    "test.org",
    "localhost",
    "invalid",
    "placeholder.com",
    "acme.com",
];

const CODE_EXTENSIONS: &[&str] = &[
    "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "swift", "kt", "kts", "java", "py", "go", "rb",
    "c", "cc", "cpp", "h", "hpp", "cs", "php", "sh", "bash", "zsh", "sql", "toml", "yaml", "yml",
    "json", "css", "scss", "proto", "graphql", "vue", "svelte", "zig", "ex", "exs", "dart", "m",
    "mm",
];

const CODE_DIR_PREFIXES: &[&str] = &[
    "app/",
    "crates/",
    "server/",
    "src/",
    "mobile/",
    "helpers/",
    "scripts/",
    "packages/",
    "lib/",
    "pkg/",
    "cmd/",
    "internal/",
    "web/",
    "tests/",
];

const DEEP_DIR_PREFIXES: &[&str] = &[
    "app/src/",
    "crates/",
    "server/src/",
    "mobile/",
    "packages/",
    "helpers/",
    "scripts/",
];

/// Metadata for a single wide unfolded table discovered in Markdown or rendered HTML.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WideTable {
    pub columns: usize,
    pub sample: String,
}

/// Non-blocking readability, layout, or hygiene warning emitted by `page_preview` and `.md`
/// `page_show`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PageLintWarning {
    EmDash {
        count: usize,
        samples: Vec<String>,
        message: &'static str,
    },
    UnprefixedAgentName {
        names: Vec<String>,
        message: &'static str,
    },
    PiiEmail {
        count: usize,
        samples: Vec<String>,
        message: &'static str,
    },
    WallOfText {
        words: usize,
        limit: usize,
        message: String,
    },
    WideTable {
        count: usize,
        #[serde(rename = "maxColumns")]
        max_columns: usize,
        samples: Vec<String>,
        message: &'static str,
    },
    CodePathJargon {
        count: usize,
        samples: Vec<String>,
        message: String,
    },
}

/// Audits extracted visible text, prose text (excluding code), non-code-block text (prose plus
/// inline code, excluding fenced `<pre>` blocks and `<details>`), and wide tables.
pub fn audit_text(
    visible_text: &str,
    prose_text: &str,
    non_code_block_text: &str,
    wide_tables: &[WideTable],
    roster_names: &[String],
) -> Vec<PageLintWarning> {
    let mut warnings = Vec::new();

    let mut em_dash_count = 0usize;
    let mut em_dash_samples = Vec::new();
    for (idx, _) in prose_text.match_indices('\u{2014}') {
        em_dash_count += 1;
        if em_dash_samples.len() < 3 {
            let mut start = idx.saturating_sub(24);
            while start > 0 && !prose_text.is_char_boundary(start) {
                start -= 1;
            }
            let mut end = (idx + '\u{2014}'.len_utf8() + 24).min(prose_text.len());
            while end < prose_text.len() && !prose_text.is_char_boundary(end) {
                end += 1;
            }
            if let Some(snippet) = prose_text.get(start..end) {
                em_dash_samples.push(snippet.split_whitespace().collect::<Vec<_>>().join(" "));
            }
        }
    }
    if em_dash_count > 0 {
        warnings.push(PageLintWarning::EmDash {
            count: em_dash_count,
            samples: em_dash_samples,
            message: "Replace em dashes (U+2014) with commas, periods, parentheses, or colons.",
        });
    }

    let mut unprefixed = Vec::new();
    for name in roster_names {
        if name.len() < 3 {
            continue;
        }
        let found = prose_text.match_indices(name.as_str()).any(|(idx, _)| {
            let before = prose_text
                .get(..idx)
                .and_then(|head| head.chars().next_back());
            let after = prose_text
                .get(idx + name.len()..)
                .and_then(|tail| tail.chars().next());
            let clean_before = before.is_none_or(|c| {
                c != '@' && !c.is_alphanumeric() && !matches!(c, '_' | '-' | '/' | '.')
            });
            let clean_after =
                after.is_none_or(|c| !c.is_alphanumeric() && !matches!(c, '_' | '-' | '/'));
            clean_before && clean_after
        });
        if found {
            unprefixed.push(name.clone());
        }
    }
    if !unprefixed.is_empty() {
        warnings.push(PageLintWarning::UnprefixedAgentName {
            names: unprefixed,
            message: "Prefix agent names with @ everywhere they appear.",
        });
    }

    let mut email_count = 0usize;
    let mut email_samples = Vec::new();
    for token in visible_text.split_whitespace() {
        if !token.contains('@') {
            continue;
        }
        for part in split_single_middot(token) {
            let cleaned = trim_email_wrappers(part);
            if let Some(masked) = real_email_masked(cleaned) {
                email_count += 1;
                if email_samples.len() < 3 && !email_samples.contains(&masked) {
                    email_samples.push(masked);
                }
            }
        }
    }
    if email_count > 0 {
        warnings.push(PageLintWarning::PiiEmail {
            count: email_count,
            samples: email_samples,
            message: "Remove real email addresses and PII from user-facing pages.",
        });
    }

    let words = non_code_block_text.split_whitespace().count();
    if words > WALL_OF_TEXT_MIN_WORDS {
        warnings.push(PageLintWarning::WallOfText {
            words,
            limit: WALL_OF_TEXT_MIN_WORDS,
            message: format!(
                "Tighten prose and cut repetitive filler ({words} unfolded words; aim for ~800-1,200 words for plans/audits). Keep main sections unfolded; only move raw file-path or log appendices into <details> if needed."
            ),
        });
    }

    let wide: Vec<&WideTable> = wide_tables
        .iter()
        .filter(|table| table.columns >= WIDE_TABLE_MIN_COLUMNS)
        .collect();
    if !wide.is_empty() {
        let max_columns = wide.iter().map(|t| t.columns).max().unwrap_or(0);
        let samples = wide
            .iter()
            .take(3)
            .map(|t| {
                if t.sample.is_empty() {
                    format!("{} columns", t.columns)
                } else {
                    format!("{} columns: {}", t.columns, t.sample)
                }
            })
            .collect();
        warnings.push(PageLintWarning::WideTable {
            count: wide.len(),
            max_columns,
            samples,
            message: "Keep tables to <= 4 columns so they stay readable on phones and narrow panes; split wider tables into short prose/bullet sections or move raw reference tables into a <details> appendix.",
        });
    }

    let code_paths = collect_code_paths(non_code_block_text);
    if code_paths.len() >= CODE_PATH_JARGON_MIN_DISTINCT {
        let count = code_paths.len();
        let samples = code_paths.into_iter().take(3).collect();
        warnings.push(PageLintWarning::CodePathJargon {
            count,
            samples,
            message: format!(
                "Found {count} raw repo file paths in prose. Describe what the person sees on screen in plain English instead, and omit file paths or move them to a <details> appendix."
            ),
        });
    }

    warnings
}

/// Parses a Markdown artifact directly (no headless browser) and runs the shared readability,
/// layout, and text lints on unfolded content outside fenced code blocks and `<details>`.
pub fn audit_markdown(markdown: &str, roster_names: &[String]) -> Vec<PageLintWarning> {
    let source = markdown.trim_start_matches('\u{feff}');
    let (meta, body_md) = parse_frontmatter(source);

    let mut visible_text = String::with_capacity(body_md.len().min(65_536));
    let mut prose_text = String::with_capacity(body_md.len().min(65_536));
    let mut non_code_block_text = String::with_capacity(body_md.len().min(65_536));

    for field in [meta.title.as_deref(), meta.subtitle.as_deref()]
        .into_iter()
        .flatten()
    {
        push_chunk(&mut visible_text, field);
        push_chunk(&mut prose_text, field);
        push_chunk(&mut non_code_block_text, field);
    }

    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_SMART_PUNCTUATION
        | Options::ENABLE_GFM;

    let mut details_depth: usize = 0;
    let mut in_code_block = false;
    let mut in_image = false;
    let mut wide_tables = Vec::new();
    let mut current_table: Option<MarkdownTableAudit> = None;

    for event in Parser::new_ext(body_md, options) {
        match event {
            Event::Html(html) | Event::InlineHtml(html) => {
                update_details_depth(&html, &mut details_depth);
            }
            Event::Start(Tag::CodeBlock(_)) => {
                in_code_block = true;
            }
            Event::End(TagEnd::CodeBlock) => {
                in_code_block = false;
                push_sep(&mut visible_text);
            }
            Event::Start(Tag::Image { .. }) => {
                in_image = true;
            }
            Event::End(TagEnd::Image) => {
                in_image = false;
            }
            Event::Start(Tag::Table(alignments)) if details_depth == 0 => {
                current_table = Some(MarkdownTableAudit {
                    columns: alignments.len(),
                    in_head: false,
                    headers: Vec::new(),
                    current_cell: String::new(),
                });
            }
            Event::Start(Tag::TableHead) => {
                if let Some(table) = current_table.as_mut() {
                    table.in_head = true;
                }
            }
            Event::End(TagEnd::TableHead) => {
                if let Some(table) = current_table.as_mut() {
                    table.in_head = false;
                }
            }
            Event::Start(Tag::TableCell) => {
                if let Some(table) = current_table.as_mut().filter(|t| t.in_head) {
                    table.current_cell.clear();
                }
            }
            Event::End(TagEnd::TableCell) => {
                if let Some(table) = current_table.as_mut().filter(|t| t.in_head) {
                    let cell = table
                        .current_cell
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ");
                    if !cell.is_empty() && table.headers.len() < 6 {
                        table.headers.push(truncate_chars(&cell, 24));
                    }
                    table.current_cell.clear();
                }
                if details_depth == 0 {
                    push_sep(&mut visible_text);
                    push_sep(&mut prose_text);
                    push_sep(&mut non_code_block_text);
                }
            }
            Event::End(TagEnd::Table) => {
                if let Some(table) = current_table.take() {
                    if table.columns >= WIDE_TABLE_MIN_COLUMNS {
                        wide_tables.push(WideTable {
                            columns: table.columns,
                            sample: truncate_chars(&table.headers.join(" | "), 80),
                        });
                    }
                }
                if details_depth == 0 {
                    push_sep(&mut visible_text);
                    push_sep(&mut prose_text);
                    push_sep(&mut non_code_block_text);
                }
            }
            Event::Text(text) => {
                if details_depth > 0 || in_image {
                    continue;
                }
                if in_code_block {
                    visible_text.push_str(&text);
                    continue;
                }
                if let Some(table) = current_table.as_mut().filter(|t| t.in_head) {
                    table.current_cell.push_str(&text);
                }
                visible_text.push_str(&text);
                prose_text.push_str(&text);
                non_code_block_text.push_str(&text);
            }
            Event::Code(code) => {
                if details_depth > 0 || in_image {
                    continue;
                }
                if let Some(table) = current_table.as_mut().filter(|t| t.in_head) {
                    table.current_cell.push_str(&code);
                }
                push_chunk(&mut visible_text, &code);
                push_chunk(&mut non_code_block_text, &code);
                push_sep(&mut prose_text);
            }
            Event::SoftBreak | Event::HardBreak => {
                if details_depth == 0 && !in_image {
                    push_sep(&mut visible_text);
                    if !in_code_block {
                        push_sep(&mut prose_text);
                        push_sep(&mut non_code_block_text);
                    }
                }
            }
            Event::End(
                TagEnd::Paragraph
                | TagEnd::Heading(_)
                | TagEnd::Item
                | TagEnd::TableRow
                | TagEnd::BlockQuote(_),
            ) if details_depth == 0 => {
                push_sep(&mut visible_text);
                push_sep(&mut prose_text);
                push_sep(&mut non_code_block_text);
            }
            _ => {}
        }
    }

    audit_text(
        &visible_text,
        &prose_text,
        &non_code_block_text,
        &wide_tables,
        roster_names,
    )
}

struct MarkdownTableAudit {
    columns: usize,
    in_head: bool,
    headers: Vec<String>,
    current_cell: String,
}

fn push_sep(buf: &mut String) {
    if !buf.is_empty() && !buf.ends_with(char::is_whitespace) {
        buf.push(' ');
    }
}

fn push_chunk(buf: &mut String, chunk: &str) {
    if chunk.is_empty() {
        return;
    }
    push_sep(buf);
    buf.push_str(chunk);
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

fn update_details_depth(mut rest: &str, depth: &mut usize) {
    while let Some((_, after_lt)) = rest.split_once('<') {
        if let Some(after_comment) = after_lt.strip_prefix("!--") {
            match after_comment.split_once("-->") {
                Some((_, tail)) => rest = tail,
                None => break,
            }
            continue;
        }
        let Some((inside, tail)) = after_lt.split_once('>') else {
            break;
        };
        let lower = inside.trim().to_ascii_lowercase();
        if let Some(after_tag) = lower.strip_prefix("details") {
            let boundary = after_tag.is_empty()
                || after_tag.starts_with(char::is_whitespace)
                || after_tag.starts_with('/');
            if boundary && !lower.ends_with('/') {
                *depth += 1;
            }
        } else if let Some(after_tag) = lower.strip_prefix("/details") {
            if after_tag.is_empty() || after_tag.starts_with(char::is_whitespace) {
                *depth = depth.saturating_sub(1);
            }
        }
        rest = tail;
    }
}

fn collect_code_paths(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut ordered = Vec::new();
    for raw in text.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | ',' | ';' | '"' | '\'' | '`'
            )
    }) {
        let token = raw.trim_matches(|c: char| matches!(c, '.' | ':' | '?' | '!'));
        let token = token.strip_prefix("./").unwrap_or(token);
        if token.len() < 4 || !is_code_path_token(token) {
            continue;
        }
        if seen.insert(token.to_owned()) {
            ordered.push(token.to_owned());
        }
    }
    ordered
}

fn is_code_path_token(token: &str) -> bool {
    if token.contains("://")
        || token.contains('@')
        || token.starts_with("www.")
        || token.starts_with("http:")
        || token.starts_with("https:")
    {
        return false;
    }
    let (base, has_line_suffix) = split_line_suffix(token);
    let base = base.trim_end_matches('/');
    if base.is_empty() {
        return false;
    }
    let slash_count = base.bytes().filter(|&b| b == b'/').count();
    let segments: Vec<&str> = base.split('/').collect();
    if segments.iter().any(|seg| !is_valid_path_segment(seg)) {
        return false;
    }

    let has_code_ext = segments.last().is_some_and(|file| has_code_extension(file));
    if has_line_suffix && has_code_ext {
        return true;
    }
    if has_code_ext && slash_count >= 2 {
        return true;
    }
    if has_code_ext
        && slash_count == 1
        && CODE_DIR_PREFIXES
            .iter()
            .any(|prefix| base.starts_with(prefix))
    {
        return true;
    }
    if slash_count >= 2
        && DEEP_DIR_PREFIXES
            .iter()
            .any(|prefix| base.starts_with(prefix))
    {
        return true;
    }
    false
}

fn split_line_suffix(token: &str) -> (&str, bool) {
    let Some((head, tail)) = token.split_once(':') else {
        return (token, false);
    };
    if tail.is_empty() {
        return (token, false);
    }
    let is_line_spec = tail
        .split(['-', ':'])
        .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()));
    if is_line_spec {
        (head, true)
    } else {
        (token, false)
    }
}

fn is_valid_path_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && !segment.starts_with('-')
        && segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn has_code_extension(file: &str) -> bool {
    let Some((stem, ext)) = file.rsplit_once('.') else {
        return false;
    };
    if stem.is_empty() || !stem.bytes().any(|b| b.is_ascii_alphabetic()) {
        return false;
    }
    CODE_EXTENSIONS
        .iter()
        .any(|known| ext.eq_ignore_ascii_case(known))
}

fn split_single_middot(token: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    for (idx, ch) in token.char_indices() {
        if ch != '·' {
            continue;
        }
        let prev_is_middot = token.get(..idx).is_some_and(|head| head.ends_with('·'));
        let next_start = idx + ch.len_utf8();
        let next_is_middot = token
            .get(next_start..)
            .is_some_and(|tail| tail.starts_with('·'));
        if !prev_is_middot && !next_is_middot {
            if let Some(piece) = token.get(start..idx).filter(|s| !s.is_empty()) {
                parts.push(piece);
            }
            start = next_start;
        }
    }
    if let Some(tail) = token.get(start..).filter(|s| !s.is_empty()) {
        parts.push(tail);
    }
    parts
}

fn trim_email_wrappers(token: &str) -> &str {
    token
        .trim_matches(|c: char| {
            matches!(
                c,
                '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | ',' | ';' | ':' | '"' | '\''
            )
        })
        .trim_end_matches('.')
}

fn is_masked_email_local(local: &str) -> bool {
    if local
        .chars()
        .any(|c| matches!(c, '*' | '•' | '●' | '◦' | '▪' | '■' | '…' | '·' | '∙' | '‧'))
    {
        return true;
    }
    if local.starts_with('.')
        || local.ends_with('.')
        || local.contains("..")
        || local.contains("___")
        || local.contains("---")
    {
        return true;
    }
    local
        .as_bytes()
        .windows(3)
        .any(|w| w.iter().all(|b| b.eq_ignore_ascii_case(&b'x')))
}

pub fn real_email_masked(candidate: &str) -> Option<String> {
    let (local, domain) = candidate.split_once('@')?;
    if local.is_empty()
        || local.len() > 64
        || domain.is_empty()
        || domain.len() > 253
        || domain.contains('@')
        || is_masked_email_local(local)
    {
        return None;
    }
    if !local
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"._%+-".contains(&b))
    {
        return None;
    }
    let domain_lower = domain.to_ascii_lowercase();
    if SAFE_EMAIL_DOMAINS
        .iter()
        .any(|safe| domain_lower == *safe || domain_lower.ends_with(&format!(".{safe}")))
    {
        return None;
    }
    let labels: Vec<&str> = domain_lower.split('.').collect();
    if labels.len() < 2 {
        return None;
    }
    let tld = labels.last().copied()?;
    if !(2..=16).contains(&tld.len()) || !tld.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    for label in &labels {
        if label.is_empty()
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return None;
        }
    }
    let first = local.chars().next().unwrap_or('*');
    Some(format!("{first}***@{domain_lower}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dense_v1_style_markdown_triggers_readability_and_hygiene_warnings() {
        let mut doc = String::from(
            "---\ntitle: UI Cleanup Plan\n---\n\n# UI Cleanup Plan\n\n\
             Chief reviewed the first draft — every screen needs attention.\n\n\
             | Screen | File | Line | Owner | Severity | Effort | Status |\n\
             | --- | --- | --- | --- | --- | --- | --- |\n\
             | Chat | `app/src/chat/sync.rs:42` | 42 | @Askin | High | M | Open |\n\
             | Rail | `app/src/agents/terminal_pages.rs:118` | 118 | @Askin | Med | S | Open |\n\n\
             Key implementation refs: `crates/sikemux-core/src/server/harness/pages.rs:943`, \
             `crates/sikemux-browser/src/tools/preview_audit.rs:777`, \
             and server/src/routes/auth.ts:45.\n\n",
        );
        // Push unfolded prose over 2,000 words (~3,400 words like the v1 dump).
        doc.push_str(&"dense verbose implementation detail explaining layout state ".repeat(480));

        let warnings = audit_markdown(&doc, &["Chief".to_owned()]);
        assert!(
            warnings
                .iter()
                .any(|w| matches!(w, PageLintWarning::WallOfText { words, .. } if *words > 3_000)),
            "expected wallOfText warning: {warnings:?}"
        );
        assert!(
            warnings.iter().any(|w| matches!(
                w,
                PageLintWarning::WideTable {
                    count: 1,
                    max_columns: 7,
                    ..
                }
            )),
            "expected wideTable warning: {warnings:?}"
        );
        assert!(
            warnings.iter().any(|w| matches!(
                w,
                PageLintWarning::CodePathJargon { count, .. } if *count >= 4
            )),
            "expected codePathJargon warning: {warnings:?}"
        );
        assert!(
            warnings
                .iter()
                .any(|w| matches!(w, PageLintWarning::EmDash { .. })),
            "expected emDash warning: {warnings:?}"
        );
        assert!(
            warnings
                .iter()
                .any(|w| matches!(w, PageLintWarning::UnprefixedAgentName { .. })),
            "expected unprefixedAgentName warning: {warnings:?}"
        );
        // Verify wallOfText guidance respects Decision #936 (never advise folding main sections).
        let wall_msg = warnings
            .iter()
            .find_map(|w| match w {
                PageLintWarning::WallOfText { message, .. } => Some(message.as_str()),
                _ => None,
            })
            .unwrap();
        assert!(wall_msg.contains("Keep main sections unfolded"));
    }

    #[test]
    fn clean_v2_markdown_and_code_blocks_and_details_appendices_stay_silent() {
        let mut doc = String::from(
            "---\ntitle: UI Cleanup Plan\nsubtitle: Plain-spoken summary\n---\n\n\
             # UI Cleanup Plan\n\n\
             @Chief and the team trimmed the top bar so the active screen stays readable on Mac, iOS/Android, and narrow panes.\n\n\
             Visit https://sikemux.com/docs/guide.html for terms, or read DESIGN.md for spacing tokens.\n\n\
             | Screen | Problem | Fix | Effort |\n\
             | --- | --- | --- | --- |\n\
             | Top bar | Crowded tabs | Single title row | Small |\n\
             | Chat rail | Truncated badges | Clean state labels | Small |\n\n\
             ```rust\n\
             // Code blocks may freely list paths:\n\
             // app/src/chat/sync.rs:42\n\
             // crates/sikemux-core/src/server/harness/pages.rs:943\n\
             // crates/sikemux-browser/src/tools/preview_audit.rs:777\n\
             // server/src/routes/auth.ts:45\n\
             ```\n\n\
             <details>\n\
             <summary>Appendix: raw file paths and wide reference table</summary>\n\n\
             - `app/src/chat/sync.rs:42`\n\
             - `app/src/agents/terminal_pages.rs:118`\n\
             - `crates/sikemux-core/src/server/harness/pages.rs:943`\n\
             - `crates/sikemux-browser/src/tools/preview_audit.rs:777`\n\
             - `server/src/routes/auth.ts:45`\n\n\
             | Screen | File | Line | Owner | Severity | Effort | Status |\n\
             | --- | --- | --- | --- | --- | --- | --- |\n\
             | Chat | app/src/chat/sync.rs | 42 | @Askin | High | M | Open |\n\n",
        );
        // Even 2,500 words inside <details> must not trigger wallOfText.
        doc.push_str(&"appendix log entry detail ".repeat(700));
        doc.push_str("\n</details>\n");

        let warnings = audit_markdown(&doc, &["Chief".to_owned()]);
        assert!(
            warnings.is_empty(),
            "clean v2 markdown with code blocks and <details> appendix should pass silently: {warnings:?}"
        );
    }

    #[test]
    fn smart_punctuation_em_dash_in_markdown_prose_is_caught_while_hr_is_ignored() {
        let clean = "# Plan\n\nFirst section.\n\n---\n\nSecond section.\n";
        assert!(audit_markdown(clean, &[]).is_empty());

        let with_triple_hyphen = "# Plan\n\nFirst section --- second clause.\n";
        let warnings = audit_markdown(with_triple_hyphen, &[]);
        assert!(
            warnings
                .iter()
                .any(|w| matches!(w, PageLintWarning::EmDash { count: 1, .. })),
            "triple hyphen rendered as em dash should warn: {warnings:?}"
        );
    }
}
