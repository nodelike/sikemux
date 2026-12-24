use std::ops::Range;

use pulldown_cmark::{Event, Options as ParserOptions, Parser, Tag, TagEnd};

const SAFE_SCHEMES: [&str; 6] = ["http", "https", "irc", "ircs", "mailto", "xmpp"];
/// Sikemux's own links a message may hold: a claim's source, which a client draws as a chip,
/// and an artifact, which opens on the desk.
const WHY_LINKS: &str = "sikemux://why/";
const ARTIFACT_LINKS: &str = "sikemux://artifact/";
/// The most letters an artifact link shows inline; its whole title stays as the link's title.
const ARTIFACT_LABEL_MOST: usize = 40;

fn is_drive_path(url: &str) -> bool {
    let mut chars = url.chars();
    matches!(
        (chars.next(), chars.next(), chars.next()),
        (Some(letter), Some(':'), Some('/' | '\\')) if letter.is_ascii_alphabetic()
    )
}

/// Whether `url` is a `sikemux://artifact/<id>` link whose id segment (before `?` or `#`) is
/// strictly 32 ASCII hex digits.
pub(crate) fn is_valid_artifact_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix(ARTIFACT_LINKS) else {
        return false;
    };
    let id = rest.split(['?', '#']).next().unwrap_or_default();
    id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Empties a link whose scheme could run code, such as `javascript:`, and keeps
/// relative links, fragments, the web and mail schemes and Sikemux's own valid links.
pub fn sanitize(url: &str, file_links: bool) -> String {
    if url.starts_with(WHY_LINKS) {
        return url.to_owned();
    }
    if url.starts_with(ARTIFACT_LINKS) {
        return if is_valid_artifact_url(url) {
            url.to_owned()
        } else {
            String::new()
        };
    }
    if file_links
        && (url
            .get(..7)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("file://"))
            || is_drive_path(url))
    {
        return url.to_owned();
    }
    let Some(colon) = url.find(':') else {
        return url.to_owned();
    };
    let before_colon = |mark: char| url.find(mark).is_some_and(|at| at < colon);
    if before_colon('/') || before_colon('?') || before_colon('#') {
        return url.to_owned();
    }
    let scheme = url.get(..colon).unwrap_or_default();
    if SAFE_SCHEMES
        .iter()
        .any(|safe| safe.eq_ignore_ascii_case(scheme))
    {
        return url.to_owned();
    }
    String::new()
}

fn markdown_link_flags() -> ParserOptions {
    ParserOptions::ENABLE_TABLES
        | ParserOptions::ENABLE_STRIKETHROUGH
        | ParserOptions::ENABLE_TASKLISTS
        | ParserOptions::ENABLE_FOOTNOTES
}

/// Every unique `sikemux://artifact/...` markdown link destination in `text`, in source order.
/// Ignores code blocks and inline code spans because `pulldown_cmark` does not parse links there.
pub fn artifact_link_urls(text: &str) -> Vec<String> {
    if !text.contains(ARTIFACT_LINKS) {
        return Vec::new();
    }
    let mut urls = Vec::new();
    for (event, _) in Parser::new_ext(text, markdown_link_flags()).into_offset_iter() {
        if let Event::Start(Tag::Link { dest_url, .. }) = event {
            if dest_url.starts_with(ARTIFACT_LINKS) && !urls.iter().any(|seen| seen == &*dest_url) {
                urls.push(dest_url.into_string());
            }
        }
    }
    urls
}

/// Replaces markdown links whose `sikemux://artifact/...` destination is rejected by `keep` with
/// their inner label text, returning `Some(rewritten)` only when at least one link changed.
pub fn downgrade_artifact_links(text: &str, keep: impl Fn(&str) -> bool) -> Option<String> {
    if !text.contains(ARTIFACT_LINKS) {
        return None;
    }
    let mut replacements: Vec<(Range<usize>, String)> = Vec::new();
    let mut active: Option<(Range<usize>, Option<usize>, Option<usize>)> = None;
    let mut depth = 0usize;
    for (event, range) in Parser::new_ext(text, markdown_link_flags()).into_offset_iter() {
        match event {
            Event::Start(Tag::Link { dest_url, .. }) => {
                if depth == 0 && dest_url.starts_with(ARTIFACT_LINKS) && !keep(&dest_url) {
                    active = Some((range, None, None));
                }
                depth += 1;
            }
            Event::End(TagEnd::Link) => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    if let Some((link_range, inner_start, inner_end)) = active.take() {
                        let label = match (inner_start, inner_end) {
                            (Some(start), Some(end)) if start <= end => {
                                text.get(start..end).unwrap_or_default().to_owned()
                            }
                            _ => String::new(),
                        };
                        replacements.push((link_range, label));
                    }
                }
            }
            _ => {
                if let Some((_, inner_start, inner_end)) = active.as_mut() {
                    if !range.is_empty() {
                        *inner_start =
                            Some(inner_start.map_or(range.start, |s| s.min(range.start)));
                        *inner_end = Some(inner_end.map_or(range.end, |e| e.max(range.end)));
                    }
                }
            }
        }
    }
    if replacements.is_empty() {
        return None;
    }
    let mut out = text.to_owned();
    for (range, label) in replacements.into_iter().rev() {
        out.replace_range(range, &label);
    }
    Some(out)
}

/// An artifact link's `words` cut to fit inline, at a word where one is near, ending in `…`;
/// none when they already fit or `href` leads elsewhere.
pub(crate) fn artifact_label(href: &str, words: &str) -> Option<String> {
    if !href.starts_with(ARTIFACT_LINKS) {
        return None;
    }
    let words = words.trim();
    words.chars().nth(ARTIFACT_LABEL_MOST)?;
    let (cut, rest) = words.split_at(words.char_indices().nth(ARTIFACT_LABEL_MOST - 1)?.0);
    let at_word = match rest.starts_with(' ') {
        true => None,
        false => cut
            .rmatch_indices(' ')
            .map(|(space, _)| cut.split_at(space).0)
            .find(|kept| kept.chars().count() >= ARTIFACT_LABEL_MOST / 2),
    };
    let kept = at_word.unwrap_or(cut);
    let kept = kept.trim_end_matches(|c: char| c.is_whitespace() || ",;:-–(".contains(c));
    Some(format!("{kept}…"))
}

#[cfg(test)]
mod tests {
    use super::{
        artifact_label, artifact_link_urls, downgrade_artifact_links, sanitize, ARTIFACT_LABEL_MOST,
    };

    #[test]
    fn keeps_web_mail_and_relative_links() {
        for url in [
            "https://a.dev/x",
            "HTTP://a.dev",
            "mailto:a@b.dev",
            "xmpp:a@b.dev",
            "ircs://irc.libera.chat",
            "docs/a.md",
            "#usage",
            "?q=1:2",
            "./a:b",
            "sikemux://why/said/1",
            "sikemux://artifact/c9d2457fa6b94acc930388e5d5095e2b",
            "sikemux://artifact/c9d2457fa6b94acc930388e5d5095e2b?ask=12",
            "sikemux://artifact/c9d2457fa6b94acc930388e5d5095e2b#section",
        ] {
            assert_eq!(sanitize(url, false), url);
        }
    }

    #[test]
    fn rejects_non_32_hex_artifact_links() {
        for url in [
            "sikemux://artifact/",
            "sikemux://artifact/c9d2",
            "sikemux://artifact/3c1411e9eecb4b9899246cd917563a89c",
            "sikemux://artifact/c9d2457fa6b94acc930388e5d5095e2z",
            "sikemux://artifact/c9d2457fa6b94acc930388e5d5095e2b/extra",
        ] {
            assert_eq!(sanitize(url, false), "", "expected {url} to be rejected");
        }
    }

    #[test]
    fn downgrades_invalid_artifact_links_and_keeps_valid_and_code() {
        let valid = "sikemux://artifact/3c1411e9eecb4b9899246cd917565466";
        let mangled = "sikemux://artifact/3c1411e9eecb4b9899246cd917563a89c";
        let missing = "sikemux://artifact/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let text = format!(
            "Read [Universal Work Detail UX]({mangled}) and [Real Spec]({valid}) and [**Ghost**]({missing}).\n\n\
             Code span: `[Ignored]({mangled})`\n\n\
             ```md\n[Also Ignored]({mangled})\n```"
        );
        assert_eq!(
            artifact_link_urls(&text),
            vec![mangled.to_owned(), valid.to_owned(), missing.to_owned()]
        );
        let rewritten = downgrade_artifact_links(&text, |href| href == valid).unwrap();
        assert_eq!(
            rewritten,
            format!(
                "Read Universal Work Detail UX and [Real Spec]({valid}) and **Ghost**.\n\n\
                 Code span: `[Ignored]({mangled})`\n\n\
                 ```md\n[Also Ignored]({mangled})\n```"
            )
        );
        assert_eq!(
            downgrade_artifact_links(&rewritten, |href| href == valid),
            None
        );
    }

    #[test]
    fn empties_schemes_that_run_code() {
        for url in [
            "javascript:alert(1)",
            "JavaScript:alert(1)",
            "vbscript:x",
            "data:text/html,<b>x</b>",
            "file:///etc/passwd",
            "sikemux://install-mod?repo=a/b",
        ] {
            assert_eq!(sanitize(url, false), "");
        }
    }

    #[test]
    fn keeps_local_files_only_where_asked() {
        assert_eq!(
            sanitize("file:///Users/me/a.png", true),
            "file:///Users/me/a.png"
        );
        assert_eq!(sanitize("C:\\work\\a.rs", true), "C:\\work\\a.rs");
        assert_eq!(sanitize("C:/work/a.rs", true), "C:/work/a.rs");
        assert_eq!(sanitize("C:\\work\\a.rs", false), "");
        assert_eq!(sanitize("javascript:alert(1)", true), "");
    }

    #[test]
    fn artifact_label_cuts_long_titles_at_a_word() {
        let label = |words: &str| artifact_label("sikemux://artifact/c9d2", words);
        assert_eq!(label("Local model plan"), None);
        assert_eq!(label(&"a".repeat(40)), None);
        let long = "Checkout isolation audit: ports, env and heavy commands across every project";
        assert_eq!(artifact_label("https://example.com", long), None);
        assert_eq!(
            label(long).as_deref(),
            Some("Checkout isolation audit: ports, env…")
        );
        assert_eq!(label(&"x".repeat(60)), Some(format!("{}…", "x".repeat(39))));
        assert_eq!(
            label("Überprüfung der Größenänderung für alle Fenster und Ansichten").as_deref(),
            Some("Überprüfung der Größenänderung für alle…")
        );
        let label = label(&"設計".repeat(30)).unwrap_or_default();
        assert_eq!(label.chars().count(), ARTIFACT_LABEL_MOST);
    }
}
