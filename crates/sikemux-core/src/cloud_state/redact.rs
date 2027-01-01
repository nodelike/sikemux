//! Takes secrets out of text before it is sealed for the cloud.

use std::borrow::Cow;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

const MARK: &str = "<redacted>";
/// A shorter Vault value would blank ordinary words.
const MIN_LITERAL: usize = 6;

static OPEN_PEM: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(clippy::expect_used, reason = "the pattern is a constant")]
    Regex::new(
        r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----(?:\s|\\n)*(?:[A-Za-z0-9+/=]{16,}(?:\s|\\n)*)+",
    )
    .expect("open pem pattern")
});

/// Whose archive this is, which decides whether scrubbing is on without being asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    SharedOrg,
    Personal,
}

#[derive(Clone, Debug, Default)]
pub struct Redactor {
    enabled: bool,
    literals: Vec<String>,
}

impl Redactor {
    /// `chosen` is the person's setting for this scope; unset is on for shared scopes only.
    /// `vault` holds the secret values the host knows.
    pub fn new(scope: Scope, chosen: Option<bool>, vault: Vec<String>) -> Self {
        let mut literals: Vec<String> = vault
            .into_iter()
            .filter(|literal| literal.len() >= MIN_LITERAL)
            .collect();
        sikemux_base::sort::by_key(&mut literals, |literal| std::cmp::Reverse(literal.len()));
        Self {
            enabled: chosen.unwrap_or(scope == Scope::SharedOrg),
            literals,
        }
    }

    pub fn text<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let mut out = Cow::Borrowed(text);
        if !self.enabled {
            return out;
        }
        for literal in &self.literals {
            if out.contains(literal.as_str()) {
                out = Cow::Owned(out.replace(literal.as_str(), MARK));
            }
        }
        let (pem, token, assigned) = crate::server::pii_scrub::secret_patterns();
        for pattern in [pem, &OPEN_PEM, token] {
            if pattern.is_match(&out) {
                out = Cow::Owned(pattern.replace_all(&out, MARK).into_owned());
            }
        }
        if assigned.is_match(&out) {
            let replaced = assigned.replace_all(&out, |found: &regex::Captures| {
                let whole = &found[0];
                let value = whole
                    .split_once([':', '='])
                    .map_or("", |(_, value)| value.trim_start());
                if looks_random(value) {
                    whole.replace(value, MARK)
                } else {
                    whole.to_owned()
                }
            });
            out = Cow::Owned(replaced.into_owned());
        }
        out
    }

    pub(super) fn value(&self, value: &mut Value) {
        if !self.enabled {
            return;
        }
        match value {
            Value::String(text) => {
                if let Cow::Owned(clean) = self.text(text) {
                    *text = clean;
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|item| self.value(item)),
            Value::Object(fields) => fields.values_mut().for_each(|item| self.value(item)),
            _ => {}
        }
    }
}

/// Long, mixed and high in entropy, so that `token: String` in source code is left alone.
fn looks_random(value: &str) -> bool {
    if value.len() < 20
        || !value.bytes().any(|byte| byte.is_ascii_digit())
        || !value.bytes().any(|byte| byte.is_ascii_alphabetic())
    {
        return false;
    }
    let mut counts = [0u32; 256];
    for byte in value.bytes() {
        if let Some(count) = counts.get_mut(usize::from(byte)) {
            *count += 1;
        }
    }
    let length = value.len() as f64;
    let entropy: f64 = counts
        .iter()
        .filter(|count| **count > 0)
        .map(|count| {
            let share = f64::from(*count) / length;
            -share * share.log2()
        })
        .sum();
    entropy > 3.5
}
