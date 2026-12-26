//! Pattern-based PII and secret scrubbing shared across crash reports and bug reporting.

use std::sync::OnceLock;

use regex::Regex;

pub struct PiiScrubResult {
    pub text: String,
    pub redactions_count: u32,
    pub categories: Vec<&'static str>,
}

struct Scrubbers {
    pem_block: Regex,
    user_home: Regex,
    url_userinfo: Regex,
    url_query: Regex,
    email: Regex,
    auth_header: Regex,
    known_token: Regex,
    kv_secret: Regex,
}

fn scrubbers() -> &'static Scrubbers {
    static SCRUBBERS: OnceLock<Scrubbers> = OnceLock::new();
    SCRUBBERS.get_or_init(|| {
        #[expect(clippy::expect_used, reason = "compile-time constant regexes")]
        Scrubbers {
            pem_block: Regex::new(
                r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?-----END [A-Z0-9 ]*PRIVATE KEY-----",
            )
            .expect("valid pem_block regex"),
            user_home: Regex::new(r#"(?i)(?:/Users/|/home/|C:\\Users\\)[^/\\\s"'<>`]+"#)
                .expect("valid user_home regex"),
            url_userinfo: Regex::new(r#"([a-zA-Z][a-zA-Z0-9+.-]*://)[^\s"'<>`/@]+@"#)
                .expect("valid url_userinfo regex"),
            url_query: Regex::new(r#"([a-zA-Z][a-zA-Z0-9+.-]*://[^\s"'<>`?#]+)[?#][^\s"'<>`]*"#)
                .expect("valid url_query regex"),
            email: Regex::new(r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b")
                .expect("valid email regex"),
            auth_header: Regex::new(
                r"(?i)\b(Bearer|Basic|SikemuxHost|SikemuxDevice)\s+[A-Za-z0-9._~+/=-]{8,}",
            )
            .expect("valid auth_header regex"),
            known_token: Regex::new(
                r"\b(?:sk-[A-Za-z0-9_-]{16,}|(?:sk|rk|pk)_live_[A-Za-z0-9_-]{10,}|gh[pousr]_[A-Za-z0-9]{16,}|github_pat_[A-Za-z0-9_]{16,}|glpat-[A-Za-z0-9_-]{16,}|xox[baprs]-[A-Za-z0-9-]{10,}|eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}|AIza[A-Za-z0-9_-]{20,}|(?:AKIA|ASIA)[0-9A-Z]{16})\b",
            )
            .expect("valid known_token regex"),
            kv_secret: Regex::new(
                r#"(?i)\b(token|api[_-]?key|apikey|secret|password|passwd|passphrase|private[_-]?key|access[_-]?key|access_token|refresh_token|authorization|credential)\s*[:=]\s*[^\s&"',;}\])]+"#,
            )
            .expect("valid kv_secret regex"),
        }
    })
}

/// Private key blocks, known token shapes, and `name = value` secret assignments.
pub(crate) fn secret_patterns() -> (&'static Regex, &'static Regex, &'static Regex) {
    let s = scrubbers();
    (&s.pem_block, &s.known_token, &s.kv_secret)
}

fn replace_counted(
    text: &mut String,
    regex: &Regex,
    replacement: &str,
    category: &'static str,
    count: &mut u32,
    categories: &mut Vec<&'static str>,
) {
    let hits = regex.find_iter(text).count();
    if hits > 0 {
        *text = regex.replace_all(text, replacement).into_owned();
        *count = count.saturating_add(hits as u32);
        if !categories.contains(&category) {
            categories.push(category);
        }
    }
}

/// Scrubs user home paths, URL credentials/queries, emails, auth headers, private keys, and known
/// token/secret patterns, reporting how many redactions were made and their categories.
pub fn scrub_pii(text: &str) -> PiiScrubResult {
    let mut out = text.to_owned();
    let mut redactions_count = 0u32;
    let mut categories = Vec::new();
    let s = scrubbers();

    replace_counted(
        &mut out,
        &s.pem_block,
        "<private-key>",
        "secrets",
        &mut redactions_count,
        &mut categories,
    );
    replace_counted(
        &mut out,
        &s.user_home,
        "<home>",
        "paths",
        &mut redactions_count,
        &mut categories,
    );
    replace_counted(
        &mut out,
        &s.url_userinfo,
        "$1",
        "secrets",
        &mut redactions_count,
        &mut categories,
    );
    replace_counted(
        &mut out,
        &s.url_query,
        "$1",
        "secrets",
        &mut redactions_count,
        &mut categories,
    );
    replace_counted(
        &mut out,
        &s.email,
        "<email>",
        "emails",
        &mut redactions_count,
        &mut categories,
    );
    replace_counted(
        &mut out,
        &s.auth_header,
        "$1 <redacted>",
        "secrets",
        &mut redactions_count,
        &mut categories,
    );
    replace_counted(
        &mut out,
        &s.known_token,
        "<token>",
        "secrets",
        &mut redactions_count,
        &mut categories,
    );
    replace_counted(
        &mut out,
        &s.kv_secret,
        "$1=<redacted>",
        "secrets",
        &mut redactions_count,
        &mut categories,
    );

    PiiScrubResult {
        text: out,
        redactions_count,
        categories,
    }
}
