//! Words picked on a Markdown artifact and handed to the composer under it. The page's
//! "Add to chat" goes to `sikemux:quote?text=…`, which never loads; the tab hands the words on.

use url::Url;

pub(crate) static PAGE_QUOTE_SCRIPT: &str = include_str!("page_quote.js");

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
