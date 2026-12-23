//! Words picked on an artifact, Markdown or the agent's own HTML, and handed to the composer
//! under it. The page's "Add to chat" goes to `sikemux:quote?text=…`, which never loads; the
//! tab hands the words on.

use std::sync::Mutex;

use url::Url;

pub(crate) static PAGE_QUOTE_SCRIPT: &str = include_str!("page_quote.js");

/// The app's own colours and font for the Add to chat pill, as CSS writes them, so it looks like
/// the app's chrome whatever page it floats over.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuoteLook {
    pub ground: String,
    pub hover: String,
    pub line: String,
    pub ink: String,
    pub accent: String,
    pub font: String,
}

impl QuoteLook {
    /// The look as the pill's CSS variables, a JS object; empty ones keep the pill's own.
    pub(crate) fn variables(&self) -> String {
        let pairs = [
            ("--bg", &self.ground),
            ("--hover", &self.hover),
            ("--line", &self.line),
            ("--ink", &self.ink),
            ("--accent", &self.accent),
            ("--font", &self.font),
        ];
        let map: serde_json::Map<String, serde_json::Value> = (pairs.into_iter())
            .filter(|(_, value)| !value.is_empty())
            .map(|(name, value)| (name.to_owned(), value.as_str().into()))
            .collect();
        serde_json::Value::Object(map).to_string()
    }
}

static LOOK: Mutex<Option<QuoteLook>> = Mutex::new(None);

pub(crate) fn look() -> QuoteLook {
    (LOOK.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
        .clone()
        .unwrap_or_default()
}

/// Keeps `look` for pills to come, and whether it changed.
pub(crate) fn set_look(look: QuoteLook) -> bool {
    let mut kept = LOOK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    kept.replace(look.clone()) != Some(look)
}

const LONGEST: usize = 8_000;

/// The words a page handed over by going to `url`, when `url` is a quote's address. They may be
/// empty; the address is still never loaded.
pub(crate) fn quoted(url: &str) -> Option<String> {
    let url = Url::parse(url).ok()?;
    if url.scheme() != "sikemux" || url.path() != "quote" {
        return None;
    }
    let words = (url.query_pairs())
        .find(|(key, _)| key == "text")
        .map(|(_, words)| words.trim().chars().take(LONGEST).collect())
        .unwrap_or_default();
    Some(words)
}

#[cfg(test)]
mod tests {
    use super::quoted;

    #[test]
    fn takes_the_words_of_a_quote_address_only() {
        let words = "Ship it, with 100% of “the” tests + docs\nnext line";
        let url = format!(
            "sikemux:quote?text={}",
            url::form_urlencoded::byte_serialize(words.as_bytes()).collect::<String>()
        );
        assert_eq!(quoted(&url).as_deref(), Some(words));
        assert_eq!(
            quoted("sikemux:quote?text=a%2Bb%20c").as_deref(),
            Some("a+b c")
        );
        assert_eq!(quoted("sikemux:quote").as_deref(), Some(""));
        assert_eq!(quoted("sikemux:"), None);
        assert_eq!(quoted("https://example.com/quote?text=hi"), None);
    }
}
