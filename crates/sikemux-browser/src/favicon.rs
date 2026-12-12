//! The site icon a tab shows in the strip. The app window only admits images
//! as `data:` URLs, so an icon is fetched here and handed to the strip inline
//! rather than passed along as an address the window could not draw.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Duration;

use crate::Tab;
use reqwest::redirect::Policy;
use reqwest::Client;
use serde::Deserialize;
use serde_json::Value;
use url::Url;

use crate::manager::BrowserManager;
use crate::{user_agent, BLANK_URL};
use sikemux_base::http::{
    builder, data_url, fetch_image, follow_if, names_private_address, public_client, shared,
};

const FETCH_TIMEOUT: Duration = Duration::from_secs(6);
/// Larger than any icon a site needs, and small enough that a strip full of
/// them still crosses to the window cheaply.
const MAX_BYTES: usize = 64 * 1024;
const CACHE_LIMIT: usize = 64;
/// The strip draws the icon at 13 points, so 32 pixels is the first size that
/// still looks sharp on a retina screen.
const WANTED: u32 = 32;

/// Icons already fetched, kept by address so a site is asked once.
pub(crate) type IconCache = HashMap<String, Option<String>>;

/// Reads the page's own icon declarations. `rel` is matched as a word so
/// `rel="shortcut icon"` counts and `rel="mask-icon"` does not.
const LINKS: &str = r#"JSON.stringify([...document.querySelectorAll("link[rel][href]")].filter((link) => /(^|\s)(icon|apple-touch-icon)(\s|$)/i.test(link.rel)).map((link) => ({ rel: link.rel.toLowerCase(), href: link.href, sizes: link.getAttribute("sizes") || "", type: (link.type || "").toLowerCase() })))"#;

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
struct IconLink {
    #[serde(default)]
    rel: String,
    #[serde(default)]
    href: String,
    #[serde(default)]
    sizes: String,
    #[serde(default, rename = "type")]
    kind: String,
}

/// Asks the tab which icon it declares, fetches it, and tells the strip.
/// Nothing is reported when the page has no usable icon — the pane draws a
/// globe until one arrives.
pub(crate) async fn refresh(manager: &BrowserManager, agent_id: String, tab_id: String, view: Tab) {
    let Some(page) = manager
        .page(&agent_id, &tab_id)
        .filter(|page| page.url != BLANK_URL)
    else {
        return;
    };
    let Ok(page_url) = Url::parse(&page.url) else {
        return;
    };
    let Some(icon) = choose(&declared(&view).await, &page_url) else {
        return;
    };

    let key = if same_host(&icon, &page_url) {
        format!("own {icon}")
    } else {
        icon.to_string()
    };
    let data = match manager.cached_icon(&key) {
        Some(known) => known,
        None => {
            let fetched = fetch(&icon, &page_url).await;
            manager.remember_icon(key, fetched.clone());
            fetched
        }
    };
    let Some(data) = data else {
        return;
    };
    manager.note_page(&agent_id, &tab_id, move |page| {
        page.favicon = Some(data);
    });
}

/// Whether two addresses belong to the same site, which is what decides if a
/// tab keeps showing its icon while the next page loads.
pub(crate) fn same_site(a: &str, b: &str) -> bool {
    let host = |url: &str| {
        Url::parse(url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
    };
    match (host(a), host(b)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

async fn declared(view: &Tab) -> Vec<IconLink> {
    let Ok(raw) = crate::tools::eval(view, LINKS).await else {
        return Vec::new();
    };
    parse_links(&raw)
}

/// The page answers with a JSON string, so the text comes back wrapped in one
/// more layer of quoting than the list it holds.
fn parse_links(raw: &str) -> Vec<IconLink> {
    let outer: Value = match serde_json::from_str(raw) {
        Ok(value) => value,
        Err(_) => return Vec::new(),
    };
    let inner = match outer {
        Value::String(text) => serde_json::from_str::<Value>(&text).unwrap_or(Value::Null),
        other => other,
    };
    serde_json::from_value(inner).unwrap_or_default()
}

/// The best icon the page declares, else the address every site answers at.
/// Apple's touch icon is only taken when the page declares nothing else, since
/// it is a home-screen tile rather than the mark the site chose for a tab.
fn choose(links: &[IconLink], page: &Url) -> Option<Url> {
    let own: Vec<&IconLink> = links
        .iter()
        .filter(|link| !link.rel.contains("apple"))
        .collect();
    let group = if own.is_empty() {
        links.iter().collect()
    } else {
        own
    };
    group
        .into_iter()
        .filter_map(|link| Url::parse(&link.href).ok().map(|url| (score(link), url)))
        .max_by_key(|(score, _)| *score)
        .map(|(_, url)| url)
        .or_else(|| page.join("/favicon.ico").ok())
}

/// A drawing first, then the smallest icon that is at least `WANTED` pixels
/// across, then one that never said how big it is, then the biggest of those
/// too small to look right.
fn score(link: &IconLink) -> i32 {
    let path = link
        .href
        .split(['?', '#'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if link.kind.contains("svg") || path.ends_with(".svg") || link.sizes.eq_ignore_ascii_case("any")
    {
        return 1000;
    }
    match widest(&link.sizes) {
        Some(pixels) if pixels >= WANTED => 900 - (pixels - WANTED).min(600) as i32,
        Some(pixels) => 100 + pixels as i32,
        None => 200,
    }
}

/// `sizes="16x16 32x32"` describes one file holding both, so the larger one is
/// what it can be drawn at.
fn widest(sizes: &str) -> Option<u32> {
    sizes
        .split_whitespace()
        .filter_map(|token| token.split(['x', 'X']).next()?.parse::<u32>().ok())
        .max()
}

/// A page may only have its icon fetched from its own host or from the public
/// internet, so a page cannot use the app to reach this machine or its network.
async fn fetch(url: &Url, page: &Url) -> Option<String> {
    if url.scheme() == "data" {
        let inline = url.to_string();
        return (inline.starts_with("data:image/") && inline.len() <= MAX_BYTES).then_some(inline);
    }
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let client = if same_host(url, page) {
        own_host_client()
    } else if names_private_address(url) {
        return None;
    } else {
        public_client()
    };
    let request = client
        .ok()?
        .get(url.clone())
        .timeout(FETCH_TIMEOUT)
        .header(reqwest::header::USER_AGENT, user_agent());
    let (bytes, mime) = fetch_image(request, MAX_BYTES).await?;
    Some(data_url(mime, &bytes))
}

fn same_host(a: &Url, b: &Url) -> bool {
    a.host_str().is_some() && a.host_str() == b.host_str()
}

/// For an icon on the page's own host, which the page can already reach, as
/// long as every redirect stays there too.
fn own_host_client() -> reqwest::Result<&'static Client> {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    shared(&CLIENT, || {
        builder().no_proxy().redirect(Policy::custom(|attempt| {
            let home = attempt.previous().first().and_then(Url::host_str);
            let stays = home.is_some() && attempt.url().host_str() == home;
            follow_if(attempt, stays)
        }))
    })
}

impl BrowserManager {
    fn cached_icon(&self, url: &str) -> Option<Option<String>> {
        self.icons
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(url)
            .cloned()
    }

    /// A failed fetch is remembered too, so a site that has no icon is not
    /// asked for one on every page it serves.
    fn remember_icon(&self, url: String, data: Option<String>) {
        let mut icons = self
            .icons
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if icons.len() >= CACHE_LIMIT {
            icons.clear();
        }
        icons.insert(url, data);
    }
}

#[cfg(test)]
#[path = "favicon_tests.rs"]
mod tests;
