const SAFE_SCHEMES: [&str; 6] = ["http", "https", "irc", "ircs", "mailto", "xmpp"];
/// Sikemux's own links a message may hold: a claim's source, which a client draws as a chip,
/// and an artifact, which opens on the desk.
const SIKEMUX_LINKS: [&str; 2] = ["sikemux://why/", ARTIFACT_LINKS];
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

/// Empties a link whose scheme could run code, such as `javascript:`, and keeps
/// relative links, fragments, the web and mail schemes and Sikemux's own links.
pub fn sanitize(url: &str, file_links: bool) -> String {
    if SIKEMUX_LINKS.iter().any(|link| url.starts_with(link)) {
        return url.to_owned();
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
    use super::{artifact_label, sanitize, ARTIFACT_LABEL_MOST};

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
        ] {
            assert_eq!(sanitize(url, false), url);
        }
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
