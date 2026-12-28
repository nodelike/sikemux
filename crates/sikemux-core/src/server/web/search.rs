//! Harness-independent core `web_search` engine routed through `web::fetch::fetch_pinned_checked`.
//!
//! Uses Brave Search JSON API when `BRAVE_SEARCH_API_KEY` is configured, and falls back to
//! zero-key DuckDuckGo HTML lite parsed purely in Rust (zero Chromium, zero new crates).
//! Every outbound search request enforces SSRF/DNS-pinning, `Offline`/`AllowlistOnly`,
//! Lethal-Trifecta, `ExternalChatTaint` hard-block, `mark_untrusted` tainting, and nonce-bounded
//! `<untrusted_web>` envelopes.

use std::sync::Arc;

use serde::Deserialize;
use serde_json::{json, Value};
use url::Url;

use crate::cli::protocol::HarnessRequest;
use crate::server::mail::sanitize::strip_invisible_unicode;
use crate::server::parts::Parts;
use crate::server::Core;

use super::extract::decode_entities;
use super::fetch::{fetch_pinned_checked, MAX_WEB_BODY_BYTES};
use super::{str_param, wrap_untrusted_web};

const MAX_QUERY_CHARS: usize = 400;
const DEFAULT_LIMIT: usize = 5;
const MAX_LIMIT: usize = 10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SearchResultItem {
    pub(crate) title: String,
    pub(crate) url: String,
    pub(crate) snippet: String,
}

#[derive(Deserialize)]
struct BraveResponse {
    #[serde(default)]
    web: Option<BraveWebResults>,
}

#[derive(Deserialize)]
struct BraveWebResults {
    #[serde(default)]
    results: Vec<BraveResult>,
}

#[derive(Deserialize)]
struct BraveResult {
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    description: String,
}

pub(crate) async fn tool_search(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    if let Some(agent_id) = request.agent_id.as_deref() {
        core.space().taint().check_external_chat_tool_with_access(
            agent_id,
            &request.project,
            "web.search",
            &request.params,
            crate::server::space::taint::ExternalChatToolAccess::default(),
        )?;
    }

    let raw_query = str_param(&request.params, "query")
        .ok_or_else(|| "`query` is required for web_search".to_owned())?;
    let clean_query: String = raw_query
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_QUERY_CHARS)
        .collect();
    let clean_query = clean_query.trim();
    if clean_query.is_empty() {
        return Err("`query` must not be empty".to_owned());
    }

    let limit = request
        .params
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(DEFAULT_LIMIT)
        .clamp(1, MAX_LIMIT);
    let domains = parse_domains(&request.params)?;
    let effective_query = apply_domain_query_hint(clean_query, &domains);

    let brave_key = std::env::var("BRAVE_SEARCH_API_KEY")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    let (provider, mut items, source_url) = if let Some(api_key) = brave_key {
        let mut search_url = Url::parse("https://api.search.brave.com/res/v1/web/search")
            .map_err(|err| format!("failed to construct Brave Search URL: {err}"))?;
        search_url
            .query_pairs_mut()
            .append_pair("q", &effective_query)
            .append_pair("count", &limit.to_string());
        let fetched = fetch_pinned_checked(
            core,
            request.agent_id.as_deref(),
            search_url.as_str(),
            &[
                ("X-Subscription-Token", api_key.as_str()),
                ("Accept", "application/json"),
            ],
            MAX_WEB_BODY_BYTES,
            #[cfg(test)]
            None,
        )
        .await?;
        if !(200..300).contains(&fetched.status) {
            return Err(format!("Brave Search returned HTTP {}", fetched.status));
        }
        let parsed = parse_brave_results(&fetched.body)?;
        ("brave", parsed, fetched.final_url)
    } else {
        let mut search_url = Url::parse("https://html.duckduckgo.com/html/")
            .map_err(|err| format!("failed to construct search URL: {err}"))?;
        search_url
            .query_pairs_mut()
            .append_pair("q", &effective_query);
        let fetched = fetch_pinned_checked(
            core,
            request.agent_id.as_deref(),
            search_url.as_str(),
            &[],
            MAX_WEB_BODY_BYTES,
            #[cfg(test)]
            None,
        )
        .await?;
        if !(200..300).contains(&fetched.status) {
            return Err(format!("web search returned HTTP {}", fetched.status));
        }
        let body = fetched.body;
        let parsed = tokio::task::spawn_blocking(move || {
            let html = String::from_utf8_lossy(&body);
            parse_duckduckgo_html(&html)
        })
        .await
        .map_err(|err| format!("web search HTML parse failed: {err}"))?;
        ("duckduckgo", parsed, fetched.final_url)
    };

    if !domains.is_empty() {
        items.retain(|item| url_matches_domains(&item.url, &domains));
    }
    items.truncate(limit);

    // ALWAYS mark the calling agent untrusted whenever web search results enter context.
    if let Some(agent_id) = request.agent_id.as_deref() {
        core.space()
            .taint()
            .mark_untrusted(agent_id, &format!("web.search:{provider}"));
    }

    let formatted_lines: Vec<String> = items
        .iter()
        .enumerate()
        .map(|(idx, item)| {
            if item.snippet.is_empty() {
                format!("{}. [{}]({})", idx + 1, item.title, item.url)
            } else {
                format!(
                    "{}. [{}]({})\n   {}",
                    idx + 1,
                    item.title,
                    item.url,
                    item.snippet
                )
            }
        })
        .collect();
    let count = items.len();
    let envelope = wrap_untrusted_web("web_search", &source_url, &formatted_lines.join("\n"));

    Ok(json!({
        "query": clean_query,
        "provider": provider,
        "count": count,
        "envelope": envelope,
    }))
}

fn parse_domains(params: &Value) -> Result<Vec<String>, String> {
    let Some(val) = params.get("domains") else {
        return Ok(Vec::new());
    };
    if val.is_null() {
        return Ok(Vec::new());
    }
    let raw_list: Vec<String> = match val {
        Value::String(s) => s
            .split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_owned)
            .collect(),
        Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let s = item
                    .as_str()
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .ok_or_else(|| "`domains` entries must be nonempty strings".to_owned())?;
                out.push(s.to_owned());
            }
            out
        }
        _ => return Err("`domains` must be an array of domain names".to_owned()),
    };
    let mut normalized = Vec::with_capacity(raw_list.len());
    for raw in raw_list {
        let dom = raw
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .trim_start_matches("*.")
            .trim_end_matches('/')
            .to_ascii_lowercase();
        if dom.is_empty()
            || dom
                .chars()
                .any(|c| !c.is_ascii_alphanumeric() && !matches!(c, '.' | '-'))
        {
            return Err(format!("invalid domain filter `{raw}`"));
        }
        normalized.push(dom);
    }
    Ok(normalized)
}

fn apply_domain_query_hint(query: &str, domains: &[String]) -> String {
    if domains.is_empty() || query.contains("site:") {
        return query.to_owned();
    }
    if let [only] = domains {
        format!("site:{only} {query}")
    } else {
        let joined = domains
            .iter()
            .take(5)
            .map(|d| format!("site:{d}"))
            .collect::<Vec<_>>()
            .join(" OR ");
        format!("({joined}) {query}")
    }
}

fn url_matches_domains(raw_url: &str, domains: &[String]) -> bool {
    let Ok(parsed) = Url::parse(raw_url) else {
        return false;
    };
    let Some(host) = parsed.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    domains
        .iter()
        .any(|d| host == *d || host.ends_with(&format!(".{d}")))
}

pub(crate) fn parse_brave_results(body: &[u8]) -> Result<Vec<SearchResultItem>, String> {
    let parsed: BraveResponse = serde_json::from_slice(body)
        .map_err(|err| format!("failed to parse Brave Search JSON: {err}"))?;
    let mut out = Vec::new();
    for item in parsed.web.map(|w| w.results).unwrap_or_default() {
        let Some(url) = sanitize_result_url(&item.url) else {
            continue;
        };
        let title = clean_snippet(&item.title, 200);
        if title.is_empty() {
            continue;
        }
        let snippet = clean_snippet(&item.description, 400);
        out.push(SearchResultItem {
            title,
            url,
            snippet,
        });
    }
    Ok(out)
}

/// Pure-Rust parser for DuckDuckGo HTML lite search results (`html.duckduckgo.com/html/`).
pub(crate) fn parse_duckduckgo_html(html: &str) -> Vec<SearchResultItem> {
    let mut results = Vec::new();
    let mut cursor = 0usize;
    let marker = "class=\"result__a\"";

    while let Some(rel) = html.get(cursor..).and_then(|s| s.find(marker)) {
        let marker_pos = cursor + rel;
        // Find opening `<a` within the unparsed window before `class="result__a"` (O(N) total).
        let a_start = html
            .get(cursor..marker_pos)
            .and_then(|before| before.rfind("<a").map(|offset| cursor + offset))
            .unwrap_or(marker_pos);
        let Some(tag_end_rel) = html.get(a_start..).and_then(|s| s.find('>')) else {
            break;
        };
        let tag_end = a_start + tag_end_rel;
        let open_tag = html.get(a_start..=tag_end).unwrap_or("");
        let Some(close_a_rel) = html.get(tag_end + 1..).and_then(|s| s.find("</a>")) else {
            break;
        };
        let title_raw = html
            .get(tag_end + 1..tag_end + 1 + close_a_rel)
            .unwrap_or("");
        cursor = tag_end + 1 + close_a_rel + 4;

        let href = extract_attr(open_tag, "href").unwrap_or_default();
        let resolved_url = unwrap_ddg_redirect(&decode_entities(&href));
        let Some(url) = sanitize_result_url(&resolved_url) else {
            continue;
        };
        let title = clean_snippet(&strip_tags(title_raw), 200);
        if title.is_empty() {
            continue;
        }

        // Look ahead up to the next result for `result__snippet`.
        let next_result_rel = html
            .get(cursor..)
            .and_then(|s| s.find(marker))
            .unwrap_or_else(|| html.len().saturating_sub(cursor));
        let block = html.get(cursor..cursor + next_result_rel).unwrap_or("");
        let snippet = extract_ddg_snippet(block);

        results.push(SearchResultItem {
            title,
            url,
            snippet,
        });
    }

    results
}

fn extract_ddg_snippet(block: &str) -> String {
    let Some(pos) = block.find("result__snippet") else {
        return String::new();
    };
    let tail = block.get(pos..).unwrap_or("");
    let Some(gt) = tail.find('>') else {
        return String::new();
    };
    let after = tail.get(gt + 1..).unwrap_or("");
    let end = after
        .find("</a>")
        .or_else(|| after.find("</div>"))
        .or_else(|| after.find("</span>"))
        .unwrap_or(after.len().min(600));
    let raw = after.get(..end).unwrap_or("");
    clean_snippet(&strip_tags(raw), 400)
}

fn unwrap_ddg_redirect(raw: &str) -> String {
    let trimmed = raw.trim();
    let candidate = if trimmed.starts_with("//") {
        format!("https:{trimmed}")
    } else if trimmed.starts_with('/') {
        format!("https://duckduckgo.com{trimmed}")
    } else {
        trimmed.to_owned()
    };
    if let Ok(parsed) = Url::parse(&candidate) {
        for (k, v) in parsed.query_pairs() {
            if k == "uddg" && !v.trim().is_empty() {
                return v.into_owned();
            }
        }
    }
    candidate
}

fn sanitize_result_url(raw: &str) -> Option<String> {
    let trimmed = strip_invisible_unicode(raw).trim().to_owned();
    let parsed = Url::parse(&trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    Some(parsed.to_string())
}

fn extract_attr(tag: &str, attr_name: &str) -> Option<String> {
    let needle = format!("{attr_name}=\"");
    if let Some(pos) = tag.find(&needle) {
        let after = tag.get(pos + needle.len()..)?;
        let end = after.find('"')?;
        return Some(after.get(..end)?.to_owned());
    }
    let needle_sq = format!("{attr_name}='");
    if let Some(pos) = tag.find(&needle_sq) {
        let after = tag.get(pos + needle_sq.len()..)?;
        let end = after.find('\'')?;
        return Some(after.get(..end)?.to_owned());
    }
    None
}

fn strip_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    decode_entities(&out)
}

fn clean_snippet(raw: &str, max_chars: usize) -> String {
    let stripped = strip_invisible_unicode(raw);
    let collapsed: String = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(max_chars).collect()
}
