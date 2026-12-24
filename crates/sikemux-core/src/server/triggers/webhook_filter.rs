//! Generic JSON/header pre-filter for webhook triggers (`where` on `trigger_add`).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

const MAX_DEPTH: usize = 3;
const MAX_CLAUSES: usize = 32;
const MAX_ANY_ITEMS: usize = 8;
const MAX_PATH_SEGMENTS: usize = 8;
const MAX_VALUE_LIST: usize = 16;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub(super) struct WebhookFilter(Map<String, Value>);

impl WebhookFilter {
    pub(super) fn parse(value: &Value) -> Result<Option<Self>, String> {
        let Value::Object(map) = value else {
            return Err("where must be a JSON object".into());
        };
        if map.is_empty() {
            return Ok(None);
        }
        let mut count = 0;
        validate_object(map, 0, &mut count)?;
        Ok(Some(Self(map.clone())))
    }

    pub(super) fn to_value(&self) -> Value {
        Value::Object(self.0.clone())
    }

    pub(super) fn matches(&self, headers: &[(String, String)], body: &[u8]) -> bool {
        let body_json = if body.is_empty() {
            None
        } else {
            serde_json::from_slice::<Value>(body).ok()
        };
        eval_object(&self.0, headers, body_json.as_ref())
    }
}

fn validate_object(
    map: &Map<String, Value>,
    depth: usize,
    count: &mut usize,
) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err(format!(
            "where nesting exceeds maximum depth of {MAX_DEPTH}"
        ));
    }
    if map.is_empty() {
        return Err("where clauses must be non-empty objects".into());
    }
    for (key, value) in map {
        *count += 1;
        if *count > MAX_CLAUSES {
            return Err(format!("where has more than {MAX_CLAUSES} clauses"));
        }
        match key.as_str() {
            "any" => {
                let Value::Array(items) = value else {
                    return Err("where.any must be a non-empty list of filter objects".into());
                };
                if items.is_empty() || items.len() > MAX_ANY_ITEMS {
                    return Err(format!(
                        "where.any must have 1 to {MAX_ANY_ITEMS} filter objects"
                    ));
                }
                for item in items {
                    let Value::Object(sub) = item else {
                        return Err("each item in where.any must be a filter object".into());
                    };
                    validate_object(sub, depth + 1, count)?;
                }
            }
            "not" => {
                let Value::Object(sub) = value else {
                    return Err("where.not must be a filter object".into());
                };
                validate_object(sub, depth + 1, count)?;
            }
            other => {
                if let Some(header) = other.strip_prefix("header.") {
                    if header.trim().is_empty() || header != header.trim() {
                        return Err(format!(
                            "where header key '{other}' must name an HTTP header, such as header.x-github-event"
                        ));
                    }
                    validate_header_expected(other, value)?;
                } else {
                    validate_path(other)?;
                    validate_body_expected(other, value)?;
                }
            }
        }
    }
    Ok(())
}

fn validate_path(path: &str) -> Result<(), String> {
    if path.is_empty() || path != path.trim() {
        return Err(format!("where field path '{path}' must be non-empty"));
    }
    let segments: Vec<&str> = path.split('.').collect();
    if segments.len() > MAX_PATH_SEGMENTS {
        return Err(format!(
            "where field path '{path}' has more than {MAX_PATH_SEGMENTS} segments"
        ));
    }
    if segments.iter().any(|segment| segment.is_empty()) {
        return Err(format!(
            "where field path '{path}' must not contain empty segments"
        ));
    }
    Ok(())
}

fn validate_header_expected(key: &str, value: &Value) -> Result<(), String> {
    match value {
        Value::String(_) => Ok(()),
        Value::Array(items)
            if !items.is_empty()
                && items.len() <= MAX_VALUE_LIST
                && items.iter().all(Value::is_string) =>
        {
            Ok(())
        }
        _ => Err(format!(
            "where '{key}' must be a string or a non-empty list of up to {MAX_VALUE_LIST} strings"
        )),
    }
}

fn is_scalar(value: &Value) -> bool {
    matches!(
        value,
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_)
    )
}

fn validate_body_expected(key: &str, value: &Value) -> Result<(), String> {
    match value {
        scalar if is_scalar(scalar) => Ok(()),
        Value::Array(items)
            if !items.is_empty()
                && items.len() <= MAX_VALUE_LIST
                && items.iter().all(is_scalar) =>
        {
            Ok(())
        }
        Value::Object(_) => Err(format!(
            "where '{key}' must match a scalar value or list of values; use dot paths for nested fields"
        )),
        _ => Err(format!(
            "where '{key}' must be a scalar value or a non-empty list of up to {MAX_VALUE_LIST} scalar values"
        )),
    }
}

fn eval_object(
    map: &Map<String, Value>,
    headers: &[(String, String)],
    body: Option<&Value>,
) -> bool {
    map.iter().all(|(key, expected)| match key.as_str() {
        "any" => expected.as_array().is_some_and(|items| {
            items.iter().any(|item| {
                item.as_object()
                    .is_some_and(|sub| eval_object(sub, headers, body))
            })
        }),
        "not" => expected
            .as_object()
            .is_some_and(|sub| !eval_object(sub, headers, body)),
        other => {
            if let Some(header_name) = other.strip_prefix("header.") {
                headers.iter().any(|(name, value)| {
                    name.eq_ignore_ascii_case(header_name) && match_str_expected(value, expected)
                })
            } else {
                let Some(body) = body else {
                    return false;
                };
                let segments: Vec<&str> = other.split('.').collect();
                let mut found = Vec::new();
                resolve(body, &segments, &mut found);
                match_values_expected(&found, expected)
            }
        }
    })
}

fn match_str_expected(actual: &str, expected: &Value) -> bool {
    match expected {
        Value::String(want) => actual == want,
        Value::Array(items) => items
            .iter()
            .any(|item| item.as_str().is_some_and(|want| actual == want)),
        _ => false,
    }
}

fn match_values_expected(found: &[&Value], expected: &Value) -> bool {
    match expected {
        Value::Array(options) => found
            .iter()
            .any(|actual| options.iter().any(|option| *actual == option)),
        scalar => found.contains(&scalar),
    }
}

fn resolve<'a>(node: &'a Value, segments: &[&str], out: &mut Vec<&'a Value>) {
    let Some((head, rest)) = segments.split_first() else {
        match node {
            Value::Array(items) => out.extend(items.iter()),
            other => out.push(other),
        }
        return;
    };
    match node {
        Value::Object(map) => {
            if let Some(next) = map.get(*head) {
                resolve(next, rest, out);
            }
        }
        Value::Array(items) => {
            for item in items {
                resolve(item, segments, out);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::WebhookFilter;

    #[test]
    fn pr_fan_filter_skips_plain_opened_and_matches_triage_or_approved() {
        let filter = WebhookFilter::parse(&json!({
            "pull_request.state": "open",
            "pull_request.draft": false,
            "any": [
                {
                    "header.x-github-event": "pull_request",
                    "action": "labeled",
                    "label.name": "triage",
                    "sender.login": "nodelike"
                },
                {
                    "header.x-github-event": "pull_request",
                    "action": "synchronize",
                    "pull_request.labels.name": "triage"
                },
                {
                    "header.x-github-event": "pull_request_review",
                    "action": "submitted",
                    "review.state": ["approved", "APPROVED"],
                    "review.user.login": "nodelike"
                }
            ]
        }))
        .unwrap()
        .unwrap();

        let pr_headers = vec![("X-GitHub-Event".to_owned(), "pull_request".to_owned())];
        let review_headers = vec![(
            "X-GitHub-Event".to_owned(),
            "pull_request_review".to_owned(),
        )];

        // Internal PR opened without triage label or approval -> skipped.
        let opened = serde_json::to_vec(&json!({
            "action": "opened",
            "sender": { "login": "nodelike" },
            "pull_request": { "state": "open", "draft": false, "labels": [] }
        }))
        .unwrap();
        assert!(!filter.matches(&pr_headers, &opened));

        // Draft PR labeled triage -> skipped.
        let draft_labeled = serde_json::to_vec(&json!({
            "action": "labeled",
            "sender": { "login": "nodelike" },
            "label": { "name": "triage" },
            "pull_request": { "state": "open", "draft": true, "labels": [{ "name": "triage" }] }
        }))
        .unwrap();
        assert!(!filter.matches(&pr_headers, &draft_labeled));

        // Open non-draft PR labeled triage by nodelike -> matches.
        let labeled = serde_json::to_vec(&json!({
            "action": "labeled",
            "sender": { "login": "nodelike" },
            "label": { "name": "triage" },
            "pull_request": { "state": "open", "draft": false, "labels": [{ "name": "triage" }] }
        }))
        .unwrap();
        assert!(filter.matches(&pr_headers, &labeled));

        // Synchronize on PR with triage label among multiple labels -> matches.
        let synced = serde_json::to_vec(&json!({
            "action": "synchronize",
            "sender": { "login": "contributor" },
            "pull_request": {
                "state": "open",
                "draft": false,
                "labels": [{ "name": "bug" }, { "name": "triage" }]
            }
        }))
        .unwrap();
        assert!(filter.matches(&pr_headers, &synced));

        // Approved review submitted by nodelike -> matches.
        let approved = serde_json::to_vec(&json!({
            "action": "submitted",
            "review": { "state": "approved", "user": { "login": "nodelike" } },
            "pull_request": { "state": "open", "draft": false, "labels": [] }
        }))
        .unwrap();
        assert!(filter.matches(&review_headers, &approved));

        // Commented review -> skipped.
        let commented = serde_json::to_vec(&json!({
            "action": "submitted",
            "review": { "state": "commented", "user": { "login": "nodelike" } },
            "pull_request": { "state": "open", "draft": false, "labels": [] }
        }))
        .unwrap();
        assert!(!filter.matches(&review_headers, &commented));
    }

    #[test]
    fn not_clause_filters_non_owner_pull_requests_and_rejects_invalid_filters() {
        let filter = WebhookFilter::parse(&json!({
            "header.x-github-event": "pull_request",
            "action": "opened",
            "not": { "pull_request.user.login": "nodelike" }
        }))
        .unwrap()
        .unwrap();
        let headers = vec![("x-github-event".to_owned(), "pull_request".to_owned())];
        let own = serde_json::to_vec(&json!({
            "action": "opened",
            "pull_request": { "user": { "login": "nodelike" } }
        }))
        .unwrap();
        let external = serde_json::to_vec(&json!({
            "action": "opened",
            "pull_request": { "user": { "login": "external-dev" } }
        }))
        .unwrap();
        assert!(!filter.matches(&headers, &own));
        assert!(filter.matches(&headers, &external));
        assert!(!filter.matches(&headers, b"not json"));

        assert!(WebhookFilter::parse(&json!({})).unwrap().is_none());
        assert!(WebhookFilter::parse(&json!("bad")).is_err());
        assert!(WebhookFilter::parse(&json!({ "any": [] })).is_err());
        assert!(WebhookFilter::parse(&json!({ "not": {} })).is_err());
        assert!(WebhookFilter::parse(&json!({ "header.": "x" })).is_err());
        assert!(WebhookFilter::parse(&json!({ "a..b": 1 })).is_err());
        assert!(WebhookFilter::parse(&json!({ "nested": { "x": 1 } })).is_err());
    }
}
