//! Compiles Markdown write-up artifacts (`.md` / `.markdown`) into a self-contained editorial
//! HTML document with optional YAML frontmatter (`title`, `subtitle`, `eyebrow`, `date`,
//! `author`, `theme: light | dark`).

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::LazyLock;

use pulldown_cmark::{
    Alignment, BlockQuoteKind, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd,
};
use regex::Regex;

#[derive(Default)]
pub(crate) struct Frontmatter {
    pub(crate) title: Option<String>,
    pub(crate) subtitle: Option<String>,
    pub(crate) eyebrow: Option<String>,
    pub(crate) date: Option<String>,
    pub(crate) author: Option<String>,
    /// `Some(dark)` when the frontmatter picks a theme; otherwise the reader's theme decides.
    pub(crate) dark: Option<bool>,
}

pub(crate) fn render(markdown: &str) -> String {
    let source = markdown.trim_start_matches('\u{feff}');
    let (meta, body_md) = parse_frontmatter(source);
    let body_has_h1 = starts_with_h1(body_md);
    let body_html = markdown_to_html(body_md, meta.dark);

    let mut doc = String::with_capacity(body_html.len() + EDITORIAL_CSS.len() + 512);
    doc.push_str("<!doctype html>\n<html lang=\"en\" data-sikemux-raw");
    match meta.dark {
        Some(true) => doc.push_str(" data-theme=\"dark\""),
        Some(false) => doc.push_str(" data-theme=\"light\""),
        None => {}
    }
    doc.push_str(">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n");
    if let Some(title) = &meta.title {
        let _ = writeln!(doc, "<title>{}</title>", escape_html(title));
    }
    doc.push_str("<style id=\"sikemux-md\">");
    doc.push_str(EDITORIAL_CSS);
    doc.push_str("</style>\n</head>\n<body>\n<main class=\"md-doc\">\n");

    let show_header = meta.eyebrow.is_some()
        || (!body_has_h1 && meta.title.is_some())
        || meta.subtitle.is_some()
        || meta.author.is_some()
        || meta.date.is_some();
    if show_header {
        doc.push_str("<header class=\"md-header\">\n");
        if let Some(eyebrow) = &meta.eyebrow {
            let _ = writeln!(doc, "<p class=\"md-eyebrow\">{}</p>", escape_html(eyebrow));
        }
        if !body_has_h1 {
            if let Some(title) = &meta.title {
                let _ = writeln!(doc, "<h1>{}</h1>", escape_html(title));
            }
        }
        if let Some(subtitle) = &meta.subtitle {
            let _ = writeln!(
                doc,
                "<p class=\"md-subtitle\">{}</p>",
                escape_html(subtitle)
            );
        }
        if meta.author.is_some() || meta.date.is_some() {
            doc.push_str("<div class=\"md-meta\">");
            if let Some(author) = &meta.author {
                let _ = write!(doc, "<span>{}</span>", escape_html(author));
            }
            if meta.author.is_some() && meta.date.is_some() {
                doc.push_str("<span class=\"md-dot\" aria-hidden=\"true\"></span>");
            }
            if let Some(date) = &meta.date {
                let _ = write!(doc, "<time>{}</time>", escape_html(date));
            }
            doc.push_str("</div>\n");
        }
        doc.push_str("</header>\n");
    }

    doc.push_str(&body_html);
    doc.push_str("</main>\n</body>\n</html>\n");
    doc
}

pub(crate) fn parse_frontmatter(source: &str) -> (Frontmatter, &str) {
    let rest = if let Some(after) = source.strip_prefix("---\r\n") {
        after
    } else if let Some(after) = source.strip_prefix("---\n") {
        after
    } else {
        return (Frontmatter::default(), source);
    };

    let mut offset = 0usize;
    let mut end_of_block = None;
    let mut after_block = None;
    for line in rest.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']).trim();
        if trimmed == "---" || trimmed == "..." {
            end_of_block = Some(offset);
            after_block = Some(offset + line.len());
            break;
        }
        offset += line.len();
    }
    let (Some(end), Some(after)) = (end_of_block, after_block) else {
        return (Frontmatter::default(), source);
    };

    let mut meta = Frontmatter::default();
    for line in rest.get(..end).unwrap_or_default().lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, raw_value)) = line.split_once(':') else {
            continue;
        };
        let value = unquote(raw_value.trim());
        if value.is_empty() {
            continue;
        }
        match key.trim().to_ascii_lowercase().as_str() {
            "title" => meta.title = Some(value),
            "subtitle" | "description" | "summary" => meta.subtitle = Some(value),
            "eyebrow" | "kicker" | "category" => meta.eyebrow = Some(value),
            "date" => meta.date = Some(value),
            "author" => meta.author = Some(value),
            "theme" | "mode" if value.eq_ignore_ascii_case("dark") => meta.dark = Some(true),
            "theme" | "mode" if value.eq_ignore_ascii_case("light") => meta.dark = Some(false),
            _ => {}
        }
    }
    (meta, rest.get(after..).unwrap_or_default())
}

fn unquote(raw: &str) -> String {
    raw.strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .map_or_else(|| raw.to_owned(), |inner| inner.trim().to_owned())
}

fn starts_with_h1(body: &str) -> bool {
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        return trimmed.starts_with("# ") || trimmed.to_ascii_lowercase().starts_with("<h1");
    }
    false
}

struct ImageCapture {
    dest_url: String,
    title: String,
    alt: String,
}

struct HeadingCapture {
    level: u8,
    explicit_id: Option<String>,
    html: String,
    plain: String,
}

enum CodeMode {
    Normal,
    Mermaid(String),
}

struct TableState {
    alignments: Vec<Alignment>,
    in_head: bool,
    tbody_open: bool,
    col: usize,
}

fn markdown_to_html(body: &str, dark: Option<bool>) -> String {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_SMART_PUNCTUATION
        | Options::ENABLE_GFM;
    let parser = Parser::new_ext(body, options);

    let mut out = String::with_capacity(body.len() * 2);
    let mut image: Option<ImageCapture> = None;
    let mut heading: Option<HeadingCapture> = None;
    let mut slugs: HashMap<String, usize> = HashMap::new();
    let mut quote_stack: Vec<bool> = Vec::new();
    let mut code_mode: Option<CodeMode> = None;
    let mut mermaid_count: usize = 0;
    let mut table: Option<TableState> = None;

    for event in parser {
        if let Some(img) = image.as_mut() {
            match event {
                Event::Text(text) | Event::Code(text) => img.alt.push_str(&text),
                Event::SoftBreak | Event::HardBreak => img.alt.push(' '),
                Event::End(TagEnd::Image) => {
                    if let Some(img) = image.take() {
                        let target = heading.as_mut().map_or(&mut out, |h| &mut h.html);
                        let safe_src = sanitize_url(&img.dest_url);
                        let _ = write!(
                            target,
                            "<img src=\"{}\" alt=\"{}\"",
                            escape_attr(&safe_src),
                            escape_attr(&img.alt)
                        );
                        if !img.title.is_empty() {
                            let _ = write!(target, " title=\"{}\"", escape_attr(&img.title));
                        }
                        if is_remote_url(&safe_src) {
                            target.push_str(" loading=\"lazy\" decoding=\"async\"");
                        }
                        target.push('>');
                    }
                }
                _ => {}
            }
            continue;
        }

        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph => out.push_str("<p>"),
                Tag::Heading { level, id, .. } => {
                    let num = match level {
                        HeadingLevel::H1 => 1,
                        HeadingLevel::H2 => 2,
                        HeadingLevel::H3 => 3,
                        HeadingLevel::H4 => 4,
                        HeadingLevel::H5 => 5,
                        HeadingLevel::H6 => 6,
                    };
                    heading = Some(HeadingCapture {
                        level: num,
                        explicit_id: id.map(|value| value.into_string()),
                        html: String::new(),
                        plain: String::new(),
                    });
                }
                Tag::BlockQuote(Some(kind)) => {
                    let (class, label) = match kind {
                        BlockQuoteKind::Note => ("note", "Note"),
                        BlockQuoteKind::Tip => ("tip", "Tip"),
                        BlockQuoteKind::Important => ("important", "Important"),
                        BlockQuoteKind::Warning => ("warning", "Warning"),
                        BlockQuoteKind::Caution => ("caution", "Caution"),
                    };
                    let _ = write!(
                        out,
                        "<aside class=\"md-callout md-callout-{class}\"><div class=\"md-callout-title\">{label}</div>"
                    );
                    quote_stack.push(true);
                }
                Tag::BlockQuote(None) => {
                    out.push_str("<blockquote>");
                    quote_stack.push(false);
                }
                Tag::CodeBlock(kind) => {
                    let lang = match kind {
                        CodeBlockKind::Fenced(info) => info
                            .split_whitespace()
                            .next()
                            .unwrap_or_default()
                            .to_owned(),
                        CodeBlockKind::Indented => String::new(),
                    };
                    if lang.eq_ignore_ascii_case("mermaid") {
                        code_mode = Some(CodeMode::Mermaid(String::new()));
                    } else if !lang.is_empty() {
                        let escaped = escape_attr(&lang);
                        let _ = write!(
                            out,
                            "<div class=\"md-code\"><div class=\"md-code-lang\">{}</div><pre><code class=\"language-{escaped}\">",
                            escape_html(&lang)
                        );
                        code_mode = Some(CodeMode::Normal);
                    } else {
                        out.push_str("<pre><code>");
                        code_mode = None;
                    }
                }
                Tag::List(None) => out.push_str("<ul>"),
                Tag::List(Some(1)) => out.push_str("<ol>"),
                Tag::List(Some(start)) => {
                    let _ = write!(out, "<ol start=\"{start}\">");
                }
                Tag::Item => out.push_str("<li>"),
                Tag::FootnoteDefinition(label) => {
                    let id = escape_attr(&label);
                    let _ = write!(
                        out,
                        "<div class=\"md-footnote\" id=\"fn-{id}\"><span class=\"md-fn-label\">{}</span><div>",
                        escape_html(&label)
                    );
                }
                Tag::Table(alignments) => {
                    out.push_str("<div class=\"md-table-wrap\"><table>");
                    table = Some(TableState {
                        alignments,
                        in_head: false,
                        tbody_open: false,
                        col: 0,
                    });
                }
                Tag::TableHead => {
                    if let Some(state) = table.as_mut() {
                        state.in_head = true;
                        state.col = 0;
                    }
                    out.push_str("<thead><tr>");
                }
                Tag::TableRow => {
                    if let Some(state) = table.as_mut() {
                        if !state.tbody_open {
                            out.push_str("<tbody>");
                            state.tbody_open = true;
                        }
                        state.col = 0;
                    }
                    out.push_str("<tr>");
                }
                Tag::TableCell => {
                    let (tag_name, align) = table.as_mut().map_or(("td", Alignment::None), |s| {
                        let align = s.alignments.get(s.col).copied().unwrap_or(Alignment::None);
                        s.col += 1;
                        (if s.in_head { "th" } else { "td" }, align)
                    });
                    match align {
                        Alignment::Left => {
                            let _ = write!(out, "<{tag_name} style=\"text-align:left\">");
                        }
                        Alignment::Center => {
                            let _ = write!(out, "<{tag_name} style=\"text-align:center\">");
                        }
                        Alignment::Right => {
                            let _ = write!(out, "<{tag_name} style=\"text-align:right\">");
                        }
                        Alignment::None => {
                            let _ = write!(out, "<{tag_name}>");
                        }
                    }
                }
                Tag::Emphasis => target(&mut out, &mut heading).push_str("<em>"),
                Tag::Strong => target(&mut out, &mut heading).push_str("<strong>"),
                Tag::Strikethrough => target(&mut out, &mut heading).push_str("<del>"),
                Tag::Superscript => target(&mut out, &mut heading).push_str("<sup>"),
                Tag::Subscript => target(&mut out, &mut heading).push_str("<sub>"),
                Tag::Link {
                    dest_url, title, ..
                } => {
                    let safe = sanitize_url(&dest_url);
                    let dst = target(&mut out, &mut heading);
                    let _ = write!(dst, "<a href=\"{}\"", escape_attr(&safe));
                    if !title.is_empty() {
                        let _ = write!(dst, " title=\"{}\"", escape_attr(&title));
                    }
                    if safe.starts_with("http://") || safe.starts_with("https://") {
                        dst.push_str(" target=\"_blank\" rel=\"noopener noreferrer\"");
                    }
                    dst.push('>');
                }
                Tag::Image {
                    dest_url, title, ..
                } => {
                    image = Some(ImageCapture {
                        dest_url: dest_url.into_string(),
                        title: title.into_string(),
                        alt: String::new(),
                    });
                }
                Tag::DefinitionList => out.push_str("<dl>"),
                Tag::DefinitionListTitle => out.push_str("<dt>"),
                Tag::DefinitionListDefinition => out.push_str("<dd>"),
                Tag::HtmlBlock | Tag::MetadataBlock(_) => {}
            },
            Event::End(tag_end) => match tag_end {
                TagEnd::Paragraph => out.push_str("</p>\n"),
                TagEnd::Heading(_) => {
                    if let Some(h) = heading.take() {
                        let base = h
                            .explicit_id
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| slugify(&h.plain));
                        let slug = if base.is_empty() {
                            String::new()
                        } else {
                            let count = slugs.entry(base.clone()).or_insert(0);
                            *count += 1;
                            if *count == 1 {
                                base
                            } else {
                                format!("{base}-{}", *count)
                            }
                        };
                        if slug.is_empty() {
                            let _ = writeln!(out, "<h{}>{}", h.level, h.html);
                            let _ = writeln!(out, "</h{}>", h.level);
                        } else {
                            let _ = writeln!(
                                out,
                                "<h{} id=\"{}\">{}</h{}>",
                                h.level,
                                escape_attr(&slug),
                                h.html,
                                h.level
                            );
                        }
                    }
                }
                TagEnd::BlockQuote(_) => {
                    if quote_stack.pop().unwrap_or(false) {
                        out.push_str("</aside>\n");
                    } else {
                        out.push_str("</blockquote>\n");
                    }
                }
                TagEnd::CodeBlock => match code_mode.take() {
                    Some(CodeMode::Mermaid(source)) => {
                        mermaid_count += 1;
                        render_mermaid_block(&mut out, &source, dark, mermaid_count);
                    }
                    Some(CodeMode::Normal) => out.push_str("</code></pre></div>\n"),
                    None => out.push_str("</code></pre>\n"),
                },
                TagEnd::List(ordered) => {
                    out.push_str(if ordered { "</ol>\n" } else { "</ul>\n" });
                }
                TagEnd::Item => out.push_str("</li>\n"),
                TagEnd::FootnoteDefinition => out.push_str("</div></div>\n"),
                TagEnd::Table => {
                    if table.as_ref().is_some_and(|s| s.tbody_open) {
                        out.push_str("</tbody>");
                    }
                    out.push_str("</table></div>\n");
                    table = None;
                }
                TagEnd::TableHead => {
                    if let Some(state) = table.as_mut() {
                        state.in_head = false;
                    }
                    out.push_str("</tr></thead>");
                }
                TagEnd::TableRow => out.push_str("</tr>"),
                TagEnd::TableCell => {
                    let close = if table.as_ref().is_some_and(|s| s.in_head) {
                        "</th>"
                    } else {
                        "</td>"
                    };
                    out.push_str(close);
                }
                TagEnd::Emphasis => target(&mut out, &mut heading).push_str("</em>"),
                TagEnd::Strong => target(&mut out, &mut heading).push_str("</strong>"),
                TagEnd::Strikethrough => target(&mut out, &mut heading).push_str("</del>"),
                TagEnd::Superscript => target(&mut out, &mut heading).push_str("</sup>"),
                TagEnd::Subscript => target(&mut out, &mut heading).push_str("</sub>"),
                TagEnd::Link => target(&mut out, &mut heading).push_str("</a>"),
                TagEnd::DefinitionList => out.push_str("</dl>\n"),
                TagEnd::DefinitionListTitle => out.push_str("</dt>"),
                TagEnd::DefinitionListDefinition => out.push_str("</dd>"),
                TagEnd::Image | TagEnd::HtmlBlock | TagEnd::MetadataBlock(_) => {}
            },
            Event::Text(text) => {
                if let Some(CodeMode::Mermaid(buf)) = code_mode.as_mut() {
                    buf.push_str(&text);
                } else if let Some(h) = heading.as_mut() {
                    h.plain.push_str(&text);
                    h.html.push_str(&escape_html(&text));
                } else {
                    out.push_str(&escape_html(&text));
                }
            }
            Event::Code(code) => {
                if let Some(h) = heading.as_mut() {
                    h.plain.push_str(&code);
                    let _ = write!(h.html, "<code>{}</code>", escape_html(&code));
                } else {
                    let _ = write!(out, "<code>{}</code>", escape_html(&code));
                }
            }
            Event::Html(raw) | Event::InlineHtml(raw) => {
                target(&mut out, &mut heading).push_str(&raw);
            }
            Event::FootnoteReference(label) => {
                let id = escape_attr(&label);
                let _ = write!(
                    target(&mut out, &mut heading),
                    "<sup><a class=\"md-fn-ref\" href=\"#fn-{id}\">{}</a></sup>",
                    escape_html(&label)
                );
            }
            Event::SoftBreak => {
                if let Some(CodeMode::Mermaid(buf)) = code_mode.as_mut() {
                    buf.push('\n');
                } else {
                    target(&mut out, &mut heading).push('\n');
                }
            }
            Event::HardBreak => target(&mut out, &mut heading).push_str("<br>"),
            Event::Rule => out.push_str("<hr>\n"),
            Event::TaskListMarker(checked) => {
                if checked {
                    out.push_str("<input class=\"md-check\" type=\"checkbox\" disabled checked> ");
                } else {
                    out.push_str("<input class=\"md-check\" type=\"checkbox\" disabled> ");
                }
            }
            Event::InlineMath(math) => {
                let _ = write!(
                    target(&mut out, &mut heading),
                    "<code class=\"md-math\">{}</code>",
                    escape_html(&math)
                );
            }
            Event::DisplayMath(math) => {
                let _ = writeln!(
                    out,
                    "<pre class=\"md-math-block\"><code>{}</code></pre>",
                    escape_html(&math)
                );
            }
        }
    }

    out
}

fn target<'a>(out: &'a mut String, heading: &'a mut Option<HeadingCapture>) -> &'a mut String {
    heading.as_mut().map_or(out, |h| &mut h.html)
}

static SVG_ID_ATTR: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(clippy::expect_used, reason = "the pattern is a constant")]
    Regex::new(r#"\bid="([^"]+)""#).expect("svg id pattern")
});

static SVG_URL_REF: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(clippy::expect_used, reason = "the pattern is a constant")]
    Regex::new(r#"="url\(#([^)]+)\)""#).expect("svg url ref pattern")
});

static SVG_ARIA_REF: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(clippy::expect_used, reason = "the pattern is a constant")]
    Regex::new(r#"\b(aria-(?:labelledby|describedby))="([^"]+)""#).expect("svg aria ref pattern")
});

static SVG_OPEN_WIDTH: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(clippy::expect_used, reason = "the pattern is a constant")]
    Regex::new(r#"^<svg\b[^>]*\bwidth="([0-9]+(?:\.[0-9]+)?)"#).expect("svg open width pattern")
});

const WIDE_DIAGRAM_PX: f64 = 740.0;
const SCROLL_DIAGRAM_PX: f64 = 1800.0;
const SCROLL_DIAGRAM_MIN_SCALE: f64 = 0.55;

/// Without a frontmatter theme the diagram is drawn in both palettes and CSS shows the one
/// matching the reader's theme, since its colours are baked into the SVG.
fn render_mermaid_block(out: &mut String, source: &str, dark: Option<bool>, index: usize) {
    let trimmed = source.trim();
    if !trimmed.is_empty() {
        let prefix = format!("mmd-{index}-");
        let drawn = match dark {
            Some(dark) => mermaid_figure(trimmed, dark, &prefix, ""),
            None => mermaid_figure(trimmed, false, &prefix, " md-mermaid-light")
                .zip(mermaid_figure(
                    trimmed,
                    true,
                    &format!("{prefix}dark-"),
                    " md-mermaid-dark",
                ))
                .map(|(light, dark)| light + &dark),
        };
        if let Some(figures) = drawn {
            out.push_str(&figures);
            return;
        }
    }
    let _ = writeln!(
        out,
        "<figure class=\"md-mermaid\"><figcaption>Mermaid diagram</figcaption><pre><code class=\"language-mermaid\">{}</code></pre></figure>",
        escape_html(source)
    );
}

fn mermaid_figure(source: &str, dark: bool, id_prefix: &str, variant: &str) -> Option<String> {
    let svg = mermaid_svg::render_with(source, &mermaid_theme(dark)).ok()?;
    let svg = scope_svg_ids(&svg, id_prefix);
    let width = svg_width(&svg);
    let wide = if width.is_some_and(|w| w > WIDE_DIAGRAM_PX) {
        " md-mermaid-wide"
    } else {
        ""
    };
    let svg = preserve_wide_readability(&svg, width);
    Some(format!(
        "<figure class=\"md-mermaid md-mermaid-svg{wide}{variant}\">{svg}</figure>\n"
    ))
}

fn svg_width(svg: &str) -> Option<f64> {
    SVG_OPEN_WIDTH
        .captures(svg)
        .and_then(|caps| caps.get(1))
        .and_then(|m| m.as_str().parse::<f64>().ok())
}

fn preserve_wide_readability(svg: &str, width: Option<f64>) -> Cow<'_, str> {
    let Some(width) = width.filter(|&w| w > SCROLL_DIAGRAM_PX) else {
        return Cow::Borrowed(svg);
    };
    let min_w = (width * SCROLL_DIAGRAM_MIN_SCALE).round() as u32;
    let Some(rest) = svg.strip_prefix("<svg") else {
        return Cow::Borrowed(svg);
    };
    Cow::Owned(format!("<svg style=\"min-width:{min_w}px\"{rest}"))
}

fn scope_svg_ids(svg: &str, prefix: &str) -> String {
    let scoped = SVG_ID_ATTR.replace_all(svg, format!("id=\"{prefix}$1\""));
    let scoped = SVG_URL_REF.replace_all(&scoped, format!("=\"url(#{prefix}$1)\""));
    SVG_ARIA_REF
        .replace_all(&scoped, format!("$1=\"{prefix}$2\""))
        .into_owned()
}

fn mermaid_theme(dark: bool) -> mermaid_svg::Theme {
    let font = Cow::Borrowed(
        "-apple-system, BlinkMacSystemFont, \"SF Pro Text\", \"Segoe UI\", Roboto, system-ui, sans-serif",
    );
    if dark {
        mermaid_svg::Theme {
            fg: Cow::Borrowed("#e7e5ef"),
            fg_muted: Cow::Borrowed("#a6a3b3"),
            bg: Cow::Borrowed("#131316"),
            actor_fill: Cow::Borrowed("#1b1b1f"),
            actor_stroke: Cow::Borrowed("#38363f"),
            lifeline: Cow::Borrowed("#2e2d33"),
            arrow_stroke: Cow::Borrowed("#8b8898"),
            note_fill: Cow::Borrowed("#2c2415"),
            note_stroke: Cow::Borrowed("#b48628"),
            activation_fill: Cow::Borrowed("#0f0f12"),
            activation_stroke: Cow::Borrowed("#38363f"),
            frame_label_fill: Cow::Borrowed("#1b1b1f"),
            flow_node_fill: Cow::Borrowed("#1b1b1f"),
            flow_node_stroke: Cow::Borrowed("#38363f"),
            flow_edge_stroke: Cow::Borrowed("#8b8898"),
            flow_label_bg: Cow::Borrowed("#131316"),
            flow_cluster_fill: Cow::Borrowed("#0f0f12"),
            flow_cluster_stroke: Cow::Borrowed("#2e2d33"),
            font_family: font,
            font_size: 13.5,
            responsive: false,
            ..mermaid_svg::Theme::dark()
        }
    } else {
        mermaid_svg::Theme {
            fg: Cow::Borrowed("#18181b"),
            fg_muted: Cow::Borrowed("#52525b"),
            bg: Cow::Borrowed("#f4f4f5"),
            actor_fill: Cow::Borrowed("#fcfcfb"),
            actor_stroke: Cow::Borrowed("#d4d4d8"),
            lifeline: Cow::Borrowed("#d4d4d8"),
            arrow_stroke: Cow::Borrowed("#71717a"),
            note_fill: Cow::Borrowed("#fef3c7"),
            note_stroke: Cow::Borrowed("#d97706"),
            activation_fill: Cow::Borrowed("#ececee"),
            activation_stroke: Cow::Borrowed("#d4d4d8"),
            frame_label_fill: Cow::Borrowed("#fcfcfb"),
            flow_node_fill: Cow::Borrowed("#fcfcfb"),
            flow_node_stroke: Cow::Borrowed("#d4d4d8"),
            flow_edge_stroke: Cow::Borrowed("#71717a"),
            flow_label_bg: Cow::Borrowed("#f4f4f5"),
            flow_cluster_fill: Cow::Borrowed("#ececee"),
            flow_cluster_stroke: Cow::Borrowed("#d4d4d8"),
            font_family: font,
            font_size: 13.5,
            responsive: false,
            ..mermaid_svg::Theme::default_theme()
        }
    }
}

fn sanitize_url(url: &str) -> String {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("javascript:")
        || lower.starts_with("vbscript:")
        || lower.starts_with("data:text/html")
    {
        return String::new();
    }
    trimmed.to_owned()
}

fn is_remote_url(url: &str) -> bool {
    url.get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"))
        || url
            .get(..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
}

fn slugify(text: &str) -> String {
    let mut slug = String::new();
    let mut dash = false;
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            dash = false;
        } else if (ch.is_whitespace() || ch == '-' || ch == '_') && !slug.is_empty() && !dash {
            slug.push('-');
            dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    slug
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

fn escape_attr(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Aura Noir's reading palette, shared by `theme: dark` and a dark reader with no frontmatter theme.
macro_rules! dark_tokens {
    () => {
        concat!(
            "--md-bg:#0b0b0d;--md-ink:#e7e5ef;--md-muted:#a6a3b3;--md-faint:#7d7a8a;",
            "--md-line:#232327;--md-line-strong:#323137;--md-surface:#131316;",
            "--md-accent:#b69aff;--md-note:#82b8ff;--md-tip:#5fe3a8;--md-warn:#ffca85;--md-danger:#ff7a7a;",
            "color-scheme:dark}",
        )
    };
}

const EDITORIAL_CSS: &str = concat!(
    ":root{",
    "--md-bg:#fcfcfb;--md-ink:#18181b;--md-muted:#52525b;--md-faint:#71717a;",
    "--md-line:#e4e4e7;--md-line-strong:#d4d4d8;--md-surface:#f4f4f5;",
    "--md-accent:#1d4ed8;--md-note:#1d4ed8;--md-tip:#15803d;--md-warn:#b45309;--md-danger:#b91c1c;",
    "color-scheme:light}",
    "html[data-theme=\"dark\"]{",
    dark_tokens!(),
    "@media (prefers-color-scheme:dark){:root:not([data-theme=\"light\"]){",
    dark_tokens!(),
    "}",
    ".md-mermaid-dark{display:none}",
    "html[data-theme=\"dark\"] .md-mermaid-light{display:none}",
    "html[data-theme=\"dark\"] .md-mermaid-dark{display:block}",
    "@media (prefers-color-scheme:dark){html:not([data-theme=\"light\"]) .md-mermaid-light{display:none}html:not([data-theme=\"light\"]) .md-mermaid-dark{display:block}}",
    "*,*::before,*::after{box-sizing:border-box}",
    "html{background:var(--md-bg);color:var(--md-ink);font-family:-apple-system,BlinkMacSystemFont,\"SF Pro Text\",\"Segoe UI\",Roboto,system-ui,sans-serif;font-size:16px;line-height:1.68;-webkit-font-smoothing:antialiased;-moz-osx-font-smoothing:grayscale;-webkit-text-size-adjust:100%}",
    "body{margin:0;overflow-wrap:break-word}",
    ".md-doc{max-width:740px;margin:0 auto;padding:clamp(28px,5vw,56px) clamp(18px,4vw,32px) 72px}",
    ".md-header{margin-bottom:28px;padding-bottom:20px;border-bottom:1px solid var(--md-line)}",
    ".md-eyebrow{margin:0 0 8px;font-size:12px;font-weight:600;letter-spacing:0.06em;text-transform:uppercase;color:var(--md-faint)}",
    ".md-subtitle{margin:10px 0 0;font-size:18px;line-height:1.5;color:var(--md-muted);text-wrap:pretty}",
    ".md-meta{display:flex;align-items:center;flex-wrap:wrap;gap:8px;margin-top:12px;font-size:13px;color:var(--md-faint)}",
    ".md-dot{width:3px;height:3px;border-radius:999px;background:currentColor;opacity:0.65}",
    "h1,h2,h3,h4,h5,h6{margin:1.7em 0 0.55em;font-weight:650;line-height:1.22;letter-spacing:-0.02em;color:var(--md-ink);text-wrap:balance}",
    "h1{margin-top:0;font-size:clamp(26px,3.6vw,34px);letter-spacing:-0.03em}",
    "h2{font-size:21px;padding-bottom:6px;border-bottom:1px solid var(--md-line)}",
    "h3{font-size:17px}",
    "h4{font-size:15px}",
    "p{margin:0 0 1em;text-wrap:pretty}",
    "ul,ol{margin:0 0 1.05em;padding-left:1.45em}",
    "li{margin:0.3em 0;text-wrap:pretty}",
    "li>p{margin-bottom:0.4em}",
    "li>ul,li>ol{margin:0.3em 0 0.3em}",
    ".md-check{margin-right:0.35em;vertical-align:middle;accent-color:var(--md-accent)}",
    "a{color:var(--md-accent);text-decoration:underline;text-underline-offset:0.18em;text-decoration-thickness:1px;text-decoration-color:color-mix(in oklab,var(--md-accent) 40%,transparent);overflow-wrap:anywhere}",
    "a:hover{text-decoration-color:var(--md-accent)}",
    "strong{font-weight:620}",
    "hr{border:0;border-top:1px solid var(--md-line);margin:2em 0}",
    "img,svg,video{max-width:100%;height:auto;border-radius:8px}",
    "canvas,iframe{max-width:100%}",
    "figure{margin:1.25em 0;max-width:100%}",
    "blockquote{margin:1.25em 0;padding:0.15em 0 0.15em 1.05em;border-left:2px solid var(--md-line-strong);color:var(--md-muted)}",
    "blockquote>:last-child{margin-bottom:0}",
    ".md-callout{margin:1.35em 0;padding:13px 16px;border-radius:8px;border:1px solid var(--md-line);border-left:2px solid var(--md-note);background:color-mix(in oklab,var(--md-note) 5%,var(--md-bg));font-size:15px}",
    ".md-callout-title{margin-bottom:4px;font-size:12px;font-weight:650;letter-spacing:0.04em;text-transform:uppercase;color:var(--md-note)}",
    ".md-callout>:last-child{margin-bottom:0}",
    ".md-callout-tip{border-left-color:var(--md-tip);background:color-mix(in oklab,var(--md-tip) 5%,var(--md-bg))}",
    ".md-callout-tip .md-callout-title{color:var(--md-tip)}",
    ".md-callout-important{border-left-color:var(--md-accent);background:color-mix(in oklab,var(--md-accent) 5%,var(--md-bg))}",
    ".md-callout-important .md-callout-title{color:var(--md-accent)}",
    ".md-callout-warning{border-left-color:var(--md-warn);background:color-mix(in oklab,var(--md-warn) 6%,var(--md-bg))}",
    ".md-callout-warning .md-callout-title{color:var(--md-warn)}",
    ".md-callout-caution{border-left-color:var(--md-danger);background:color-mix(in oklab,var(--md-danger) 6%,var(--md-bg))}",
    ".md-callout-caution .md-callout-title{color:var(--md-danger)}",
    "code,kbd,pre,samp{font-family:ui-monospace,SFMono-Regular,\"SF Mono\",Menlo,Consolas,monospace}",
    ":not(pre)>code{font-size:0.86em;padding:0.14em 0.38em;border-radius:4px;background:var(--md-surface);border:1px solid var(--md-line);overflow-wrap:anywhere}",
    ".md-code,.md-mermaid{margin:1.25em 0;max-width:100%;border-radius:8px;border:1px solid var(--md-line);background:var(--md-surface);overflow:hidden}",
    ".md-mermaid-svg{padding:10px 14px;overflow-x:auto;-webkit-overflow-scrolling:touch}",
    ".md-mermaid-svg svg{display:block;margin:0 auto;max-width:100%;height:auto;border-radius:0}",
    "@media (min-width:860px){.md-doc>.md-mermaid-wide{width:min(960px,calc(100vw - 80px));max-width:none;margin-left:50%;transform:translateX(-50%)}}",
    ".md-code-lang,.md-mermaid figcaption{padding:6px 12px;font-size:11.5px;font-weight:550;color:var(--md-faint);border-bottom:1px solid var(--md-line);font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace}",
    "pre{margin:1.25em 0;max-width:100%;padding:13px 15px;overflow-x:auto;-webkit-overflow-scrolling:touch;border-radius:8px;border:1px solid var(--md-line);background:var(--md-surface);font-size:13.5px;line-height:1.55}",
    ".md-code pre,.md-mermaid pre{margin:0;border:0;border-radius:0;background:transparent}",
    "pre code{padding:0;border:0;background:transparent;font-size:inherit}",
    ".md-table-wrap{margin:1.35em 0;max-width:100%;overflow-x:auto;-webkit-overflow-scrolling:touch}",
    "table{width:100%;border-collapse:collapse;font-size:14.5px;line-height:1.5;font-variant-numeric:tabular-nums}",
    "th,td{padding:9px 12px;text-align:left;vertical-align:top;border-bottom:1px solid var(--md-line)}",
    "thead th{font-size:12.5px;font-weight:620;color:var(--md-muted);border-bottom:1px solid var(--md-line-strong);white-space:nowrap}",
    "tbody tr:hover{background:color-mix(in oklab,var(--md-ink) 2.5%,transparent)}",
    "details{margin:1em 0;padding:10px 14px;border:1px solid var(--md-line);border-radius:8px;background:color-mix(in oklab,var(--md-surface) 55%,var(--md-bg))}",
    "details+details{margin-top:8px}",
    "summary{position:relative;display:block;padding-left:18px;line-height:1.55;text-align:left;cursor:pointer;font-weight:580;font-size:15px;list-style:none;user-select:none}",
    "summary::marker{content:\"\";display:none}",
    "summary::-webkit-details-marker{display:none}",
    "summary::before{content:\"\";position:absolute;left:2px;top:0.575em;width:6px;height:6px;border-right:1.5px solid var(--md-faint);border-bottom:1.5px solid var(--md-faint);transform:rotate(-45deg);transition:transform 140ms ease;pointer-events:none}",
    "details[open]>summary::before{transform:rotate(45deg);top:0.48em}",
    "details[open]>summary{margin-bottom:10px;padding-bottom:8px;border-bottom:1px solid var(--md-line)}",
    "details>:last-child{margin-bottom:0}",
    ".md-footnote{display:flex;gap:8px;margin-top:8px;font-size:13.5px;color:var(--md-muted)}",
    ".md-footnote>div{min-width:0}",
    ".md-fn-label{font-weight:600;color:var(--md-faint)}",
    ".md-fn-ref{text-decoration:none;font-size:0.85em}",
    "@media (max-width:640px){.md-doc{padding:20px max(16px,env(safe-area-inset-right)) max(56px,env(safe-area-inset-bottom)) max(16px,env(safe-area-inset-left))}.md-header{margin-bottom:22px;padding-bottom:16px}.md-subtitle{font-size:16px}h2{font-size:19px}h3{font-size:16px}pre{padding:11px 12px;font-size:13px}.md-callout{padding:11px 13px;font-size:14.5px}details{padding:9px 12px}summary{min-height:32px}table{font-size:13.5px}th,td{padding:8px 9px}}",
    "@page{size:auto;margin:18mm 16mm}",
    "@media print{",
    ".md-mermaid-light{display:block!important}.md-mermaid-dark{display:none!important}",
    ":root,:root:not([data-theme=\"light\"]),html[data-theme=\"dark\"]{--md-bg:#fff;--md-ink:#18181b;--md-muted:#52525b;--md-faint:#71717a;--md-line:#e4e4e7;--md-line-strong:#d4d4d8;--md-surface:#f4f4f5;--md-accent:#1d4ed8;--md-note:#1d4ed8;--md-tip:#15803d;--md-warn:#b45309;--md-danger:#b91c1c;color-scheme:light}",
    ".md-doc{max-width:none;padding:0}",
    ".md-table-wrap,.md-code,.md-mermaid,pre{overflow:visible}",
    ".md-doc>.md-mermaid-wide{width:auto;max-width:100%;margin-left:0;transform:none}",
    ".md-mermaid-svg svg{min-width:0!important;max-width:100%}",
    "pre{white-space:pre-wrap;overflow-wrap:anywhere}",
    "h1,h2,h3,h4,h5,h6,thead{break-after:avoid}",
    "thead{display:table-header-group}",
    "thead th{white-space:normal}",
    "th,td{overflow-wrap:anywhere}",
    "tr,pre,figure,img,svg,.md-code,.md-mermaid,.md-callout{break-inside:avoid}",
    "tbody tr:hover{background:none}",
    "}",
);
