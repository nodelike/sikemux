use std::collections::{HashMap, HashSet};

use super::family::Family;
use super::manifest::Tool;

const BM25_K1: f64 = 1.5;
const BM25_B: f64 = 0.75;
const MAX_RESULTS: usize = 10;

pub struct SearchHit<'a> {
    pub call_name: String,
    pub action: Option<String>,
    pub tool: &'a Tool,
    pub score: f64,
}

struct Document<'a> {
    call_name: String,
    action: Option<String>,
    tool: &'a Tool,
    term_freqs: HashMap<String, usize>,
    length: usize,
}

pub fn search_tools<'a>(
    families: &[Family],
    tools: &[&'a Tool],
    query: &str,
) -> Vec<SearchHit<'a>> {
    let query_terms = tokenize(query);
    if query_terms.is_empty() || tools.is_empty() {
        return Vec::new();
    }

    let docs: Vec<Document<'a>> = tools
        .iter()
        .map(|tool| build_document(families, tool))
        .collect();

    let total_docs = docs.len() as f64;
    let avg_len = (docs.iter().map(|d| d.length).sum::<usize>() as f64 / total_docs).max(1.0);

    let mut doc_freq: HashMap<&str, usize> = HashMap::new();
    for term in &query_terms {
        let count = docs
            .iter()
            .filter(|doc| doc.term_freqs.contains_key(term.as_str()))
            .count();
        doc_freq.insert(term.as_str(), count);
    }

    let mut hits: Vec<SearchHit<'a>> = Vec::new();
    for doc in docs {
        let mut score = 0.0f64;
        let dl = doc.length as f64;
        for term in &query_terms {
            let tf = doc.term_freqs.get(term.as_str()).copied().unwrap_or(0) as f64;
            if tf == 0.0 {
                continue;
            }
            let df = doc_freq.get(term.as_str()).copied().unwrap_or(0) as f64;
            let idf = ((total_docs - df + 0.5) / (df + 0.5) + 1.0).ln();
            let norm =
                tf * (BM25_K1 + 1.0) / (tf + BM25_K1 * (1.0 - BM25_B + BM25_B * (dl / avg_len)));
            score += idf * norm;
        }
        if score > 0.0 {
            hits.push(SearchHit {
                call_name: doc.call_name,
                action: doc.action,
                tool: doc.tool,
                score,
            });
        }
    }

    hits.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.tool.name.cmp(&b.tool.name))
    });
    hits.truncate(MAX_RESULTS);
    hits
}

fn build_document<'a>(families: &[Family], tool: &'a Tool) -> Document<'a> {
    let (call_name, action) = families
        .iter()
        .find_map(|family| {
            let act = tool
                .name
                .strip_prefix(family.name.as_str())?
                .strip_prefix('_')?;
            Some((family.name.clone(), Some(act.to_owned())))
        })
        .unwrap_or_else(|| (tool.name.clone(), None));

    let mut term_freqs: HashMap<String, usize> = HashMap::new();
    let mut length = 0usize;

    // Weight tool & family name higher so exact connector/tool matches rank first.
    for term in tokenize(&tool.name) {
        *term_freqs.entry(term).or_insert(0) += 3;
        length += 3;
    }
    if let Some(act) = &action {
        for term in tokenize(act) {
            *term_freqs.entry(term).or_insert(0) += 2;
            length += 2;
        }
    }
    for term in tokenize(tool.description()) {
        *term_freqs.entry(term).or_insert(0) += 1;
        length += 1;
    }
    for prop in tool.property_names() {
        for term in tokenize(prop) {
            *term_freqs.entry(term).or_insert(0) += 1;
            length += 1;
        }
    }

    Document {
        call_name,
        action,
        tool,
        term_freqs,
        length,
    }
}

fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut seen = HashSet::new();

    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            if ch.is_ascii_uppercase() && !current.is_empty() {
                push_token(&mut current, &mut tokens, &mut seen);
            }
            current.push(ch.to_ascii_lowercase());
        } else if !current.is_empty() {
            push_token(&mut current, &mut tokens, &mut seen);
        }
    }
    if !current.is_empty() {
        push_token(&mut current, &mut tokens, &mut seen);
    }
    tokens
}

fn push_token(current: &mut String, tokens: &mut Vec<String>, _seen: &mut HashSet<String>) {
    if current.len() >= 2 {
        tokens.push(std::mem::take(current));
    } else {
        current.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ranks_matching_tool_and_family_highest() -> Result<(), serde_json::Error> {
        let notion_search: Tool = serde_json::from_value(json!({
            "name": "notion_search_pages",
            "method": "run:search_pages",
            "description": "Search pages and databases in Notion",
            "properties": { "query": { "type": "string" } },
            "required": ["query"],
            "family": { "name": "notion", "description": "Notion docs" }
        }))?;
        let sentry_issues: Tool = serde_json::from_value(json!({
            "name": "sentry_list_issues",
            "method": "run:list_issues",
            "description": "List crash issues and stack traces in Sentry",
            "properties": { "project": { "type": "string" } },
            "required": [],
            "family": { "name": "sentry", "description": "Sentry errors" }
        }))?;

        let families = vec![
            Family {
                name: "notion".into(),
                description: "Notion docs".into(),
            },
            Family {
                name: "sentry".into(),
                description: "Sentry errors".into(),
            },
        ];
        let tools = [&notion_search, &sentry_issues];
        let hits = search_tools(&families, &tools, "stack traces crash");
        assert_eq!(hits.first().map(|h| h.call_name.as_str()), Some("sentry"));
        assert_eq!(
            hits.first().and_then(|h| h.action.as_deref()),
            Some("list_issues")
        );
        Ok(())
    }
}
