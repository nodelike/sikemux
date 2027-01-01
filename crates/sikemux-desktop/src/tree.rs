//! AX tree representation, opaque element tokens (`s<gen>:<id>`), compact
//! semantic tree formatting, and incremental tree diffs (`+`, `~`, `-`, `>`).

use std::collections::{HashMap, HashSet};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowInfo {
    pub window_id: u64,
    pub pid: u32,
    pub app: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    pub title: String,
    pub bounds: Rect,
    pub scale: f64,
    pub frontmost: bool,
    pub on_current_space: bool,
    pub minimized: bool,
    pub elevated: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AxNode {
    pub id: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<u32>,
    pub depth: u16,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subrole: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub enabled: bool,
    pub focused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<Rect>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub path: Vec<usize>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unreadable: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeSnapshot {
    pub window: WindowInfo,
    pub nodes: Vec<AxNode>,
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncation_reason: Option<String>,
    pub elapsed_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper_gen: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct StoredSnapshot {
    pub generation: u64,
    pub snapshot: TreeSnapshot,
}

impl StoredSnapshot {
    pub fn state_id(&self) -> String {
        format!("s{}", self.generation)
    }

    pub fn short_ref_for(&self, id: u32) -> String {
        format!("e{id}")
    }

    pub fn token_for(&self, id: u32) -> String {
        format!("s{}:{id}", self.generation)
    }

    pub fn validate_state_id(&self, state_id: &str) -> Result<(), String> {
        let trimmed = state_id.trim();
        let gen_str = trimmed.strip_prefix('s').ok_or_else(|| {
            format!(
                "[stale_state] invalid stateId '{state_id}'; expected s<gen> from desktop state"
            )
        })?;
        let gen: u64 = gen_str.parse().map_err(|_| {
            format!(
                "[stale_state] invalid stateId generation in '{state_id}'; expected s<gen> from desktop state"
            )
        })?;
        if gen != self.generation {
            return Err(format!(
                "[stale_state] stale stateId '{state_id}' (current snapshot is s{}); call desktop state again before dispatching actions",
                self.generation
            ));
        }
        Ok(())
    }

    pub fn resolve_token(&self, token: &str) -> Result<&AxNode, String> {
        let trimmed = token.trim();
        if let Some(id_str) = trimmed.strip_prefix('e') {
            if let Ok(id) = id_str.parse::<u32>() {
                return self
                    .snapshot
                    .nodes
                    .iter()
                    .find(|n| n.id == id)
                    .ok_or_else(|| format!("element '{trimmed}' not found in current snapshot"));
            }
        }
        let rest = trimmed.strip_prefix('s').ok_or_else(|| {
            format!(
                "invalid element ref '{token}'; expected e<id> or s<gen>:<id> from desktop snapshot"
            )
        })?;
        let (gen_str, id_str) = rest.split_once(':').ok_or_else(|| {
            format!(
                "invalid element ref '{token}'; expected e<id> or s<gen>:<id> from desktop snapshot"
            )
        })?;
        let gen: u64 = gen_str
            .parse()
            .map_err(|_| format!("invalid element token generation in '{token}'"))?;
        let id: u32 = id_str
            .parse()
            .map_err(|_| format!("invalid element token id in '{token}'"))?;
        if gen != self.generation {
            return Err(format!(
                "stale element token '{token}' (current snapshot is s{}); call desktop snapshot again",
                self.generation
            ));
        }
        self.snapshot
            .nodes
            .iter()
            .find(|n| n.id == id)
            .ok_or_else(|| format!("element '{token}' not found in current snapshot"))
    }
}

/// Computes stable semantic keys keyed by `(parent_key, role, name)` + occurrence index
/// so sibling insertions do not cascade diffs across unchanged trailing siblings.
fn build_semantic_keys(nodes: &[AxNode]) -> HashMap<u32, String> {
    let mut keys: HashMap<u32, String> = HashMap::with_capacity(nodes.len());
    let mut sibling_counts: HashMap<(Option<u32>, String, String), usize> = HashMap::new();
    for node in nodes {
        let parent_key = node
            .parent
            .and_then(|pid| keys.get(&pid).cloned())
            .unwrap_or_default();
        let norm_name = node
            .name
            .as_deref()
            .map(str::trim)
            .unwrap_or_default()
            .to_owned();
        let count_key = (node.parent, node.role.clone(), norm_name.clone());
        let occ = sibling_counts.entry(count_key).or_insert(0);
        let idx = *occ;
        *occ += 1;
        let key = format!("{parent_key}/{}[{norm_name}]#{idx}", node.role);
        keys.insert(node.id, key);
    }
    keys
}

#[derive(Clone, Debug, PartialEq)]
struct NodeDigest {
    role: String,
    name: Option<String>,
    value: Option<String>,
    enabled: bool,
    focused: bool,
    bounds: Option<[i32; 4]>,
}

fn digest_of(node: &AxNode) -> NodeDigest {
    NodeDigest {
        role: node.role.clone(),
        name: node.name.clone(),
        value: node.value.clone(),
        enabled: node.enabled,
        focused: node.focused,
        bounds: node.bounds.map(|b| {
            [
                b.x.round() as i32,
                b.y.round() as i32,
                b.w.round() as i32,
                b.h.round() as i32,
            ]
        }),
    }
}

/// Formats a compact, token-efficient outline of the AX tree with short `e#` refs.
pub fn format_tree_text(stored: &StoredSnapshot) -> String {
    format_tree_text_opts(stored, false)
}

/// Formats the AX tree outline with optional `@(x,y,wxH)` coordinate annotations.
pub fn format_tree_text_opts(stored: &StoredSnapshot, include_bounds: bool) -> String {
    let mut lines = Vec::with_capacity(stored.snapshot.nodes.len());
    for node in &stored.snapshot.nodes {
        let indent = "  ".repeat(usize::from(node.depth.min(12)));
        lines.push(format!(
            "{indent}{}",
            format_node_line(stored, node, include_bounds)
        ));
    }
    lines.join("\n")
}

fn format_node_line(stored: &StoredSnapshot, node: &AxNode, include_bounds: bool) -> String {
    let short_ref = stored.short_ref_for(node.id);
    let mut line = format!("[{short_ref}] {}", node.role);
    if let Some(name) = node.name.as_deref().filter(|s| !s.is_empty()) {
        line.push_str(&format!(" \"{}\"", escape_inline(name)));
    }
    if let Some(val) = node.value.as_deref().filter(|s| !s.is_empty()) {
        if node.name.as_deref() != Some(val) {
            line.push_str(&format!(" val=\"{}\"", escape_inline(val)));
        }
    }
    if !node.enabled {
        line.push_str(" (disabled)");
    }
    if node.focused {
        line.push_str(" *focused*");
    }
    if include_bounds {
        if let Some(b) = node.bounds {
            line.push_str(&format!(
                " @({},{},{}x{})",
                b.x.round() as i32,
                b.y.round() as i32,
                b.w.round() as i32,
                b.h.round() as i32
            ));
        }
    }
    line
}

fn escape_inline(s: &str) -> String {
    s.replace(['\n', '\r'], " ").replace('"', "'")
}

/// Computes an incremental semantic diff (`+` added, `~` changed, `-` removed, `>` focus moved)
/// between `previous` and `current`, falling back to a fresh outline when delta exceeds 40%.
pub fn diff_snapshots(previous: &StoredSnapshot, current: &StoredSnapshot) -> Value {
    let prev_keys = build_semantic_keys(&previous.snapshot.nodes);
    let curr_key_map = build_semantic_keys(&current.snapshot.nodes);

    let mut prev_by_key: HashMap<&str, &AxNode> = HashMap::new();
    for node in &previous.snapshot.nodes {
        if let Some(key) = prev_keys.get(&node.id) {
            prev_by_key.insert(key.as_str(), node);
        }
    }

    let mut curr_keys: HashSet<&str> = HashSet::new();
    let mut patch_lines = Vec::new();
    let mut added = 0usize;
    let mut changed = 0usize;
    let mut removed = 0usize;
    let mut focus_changed = false;

    let prev_focused = previous
        .snapshot
        .nodes
        .iter()
        .find(|n| n.focused)
        .and_then(|n| prev_keys.get(&n.id).map(String::as_str));
    let curr_focused = current
        .snapshot
        .nodes
        .iter()
        .find(|n| n.focused)
        .and_then(|n| {
            curr_key_map
                .get(&n.id)
                .map(|k| (k.as_str(), current.short_ref_for(n.id), n))
        });

    if let Some((fk, ref ftok, fnode)) = curr_focused {
        if prev_focused != Some(fk) {
            focus_changed = true;
            patch_lines.push(format!(
                ">{ftok} {} {}",
                fnode.role,
                fnode.name.as_deref().unwrap_or_default()
            ));
        }
    }

    for node in &current.snapshot.nodes {
        let Some(key) = curr_key_map.get(&node.id).map(String::as_str) else {
            continue;
        };
        curr_keys.insert(key);
        match prev_by_key.get(key) {
            None => {
                added += 1;
                patch_lines.push(format!("+{}", format_node_line(current, node, false)));
            }
            Some(old) => {
                let d_old = digest_of(old);
                let d_new = digest_of(node);
                if d_old != d_new {
                    changed += 1;
                    let mut deltas = Vec::new();
                    if d_old.name != d_new.name {
                        deltas.push(format!(
                            "name={:?}->{:?}",
                            d_old.name.as_deref().unwrap_or(""),
                            d_new.name.as_deref().unwrap_or("")
                        ));
                    }
                    if d_old.value != d_new.value {
                        deltas.push(format!(
                            "val={:?}->{:?}",
                            d_old.value.as_deref().unwrap_or(""),
                            d_new.value.as_deref().unwrap_or("")
                        ));
                    }
                    if d_old.enabled != d_new.enabled {
                        deltas.push(format!("enabled={}", d_new.enabled));
                    }
                    if d_old.focused != d_new.focused {
                        deltas.push(format!("focused={}", d_new.focused));
                    }
                    if d_old.bounds != d_new.bounds {
                        if let Some(b) = d_new.bounds {
                            deltas.push(format!("bounds=({},{},{}x{})", b[0], b[1], b[2], b[3]));
                        }
                    }
                    patch_lines.push(format!(
                        "~[{}] {} {}",
                        current.short_ref_for(node.id),
                        node.role,
                        deltas.join(" ")
                    ));
                }
            }
        }
    }

    // Suppress `-` removals when the current traversal truncated early so unvisited nodes
    // are not falsely reported as deleted.
    if !current.snapshot.truncated {
        for node in &previous.snapshot.nodes {
            if let Some(key) = prev_keys.get(&node.id).map(String::as_str) {
                if !curr_keys.contains(key) {
                    removed += 1;
                    patch_lines.push(format!(
                        "-[{}] {} {}",
                        previous.short_ref_for(node.id),
                        node.role,
                        node.name.as_deref().unwrap_or_default()
                    ));
                }
            }
        }
    }

    let total = current.snapshot.nodes.len();
    let churn = added + changed + removed;
    if total >= 10 && churn * 10 > total * 4 {
        return json!({
            "diff": false,
            "fallbackReason": "delta_exceeded_40_percent",
            "baseGeneration": format!("s{}", previous.generation),
            "generation": format!("s{}", current.generation),
            "stateId": current.state_id(),
            "nodeCount": total,
            "tree": format_tree_text(current),
        });
    }

    let unchanged = added == 0 && changed == 0 && removed == 0 && !focus_changed;
    json!({
        "diff": true,
        "unchanged": unchanged,
        "baseGeneration": format!("s{}", previous.generation),
        "generation": format!("s{}", current.generation),
        "stateId": current.state_id(),
        "summary": {
            "added": added,
            "changed": changed,
            "removed": removed,
            "focusChanged": focus_changed,
            "totalNodes": total,
        },
        "patch": patch_lines.join("\n"),
    })
}

/// Converts AX nodes to compact agent-facing JSON objects with short `e#` refs and opaque tokens.
pub fn nodes_to_json(stored: &StoredSnapshot) -> Vec<Value> {
    stored
        .snapshot
        .nodes
        .iter()
        .map(|node| {
            let mut obj = serde_json::Map::new();
            obj.insert("ref".into(), json!(stored.short_ref_for(node.id)));
            obj.insert("token".into(), json!(stored.token_for(node.id)));
            obj.insert("role".into(), json!(node.role));
            obj.insert("depth".into(), json!(node.depth));
            if let Some(name) = &node.name {
                obj.insert("name".into(), json!(name));
            }
            if let Some(val) = &node.value {
                obj.insert("value".into(), json!(val));
            }
            if let Some(desc) = &node.description {
                obj.insert("description".into(), json!(desc));
            }
            if !node.enabled {
                obj.insert("enabled".into(), json!(false));
            }
            if node.focused {
                obj.insert("focused".into(), json!(true));
            }
            if let Some(bounds) = &node.bounds {
                obj.insert("bounds".into(), json!(bounds));
            }
            if !node.actions.is_empty() {
                obj.insert("actions".into(), json!(node.actions));
            }
            if node.unreadable {
                obj.insert("unreadable".into(), json!(true));
            }
            Value::Object(obj)
        })
        .collect()
}

pub fn redact_text(input: &str, secrets: &[String]) -> String {
    let mut out = input.to_owned();
    for secret in secrets {
        if secret.len() >= 3 {
            out = out.replace(secret, "[REDACTED]");
        }
    }
    out
}

pub fn redact_snapshot(snapshot: &mut TreeSnapshot, secrets: &[String]) {
    if secrets.is_empty() {
        return;
    }
    snapshot.window.title = redact_text(&snapshot.window.title, secrets);
    for node in &mut snapshot.nodes {
        if let Some(name) = &mut node.name {
            *name = redact_text(name, secrets);
        }
        if let Some(val) = &mut node.value {
            *val = redact_text(val, secrets);
        }
        if let Some(desc) = &mut node.description {
            *desc = redact_text(desc, secrets);
        }
    }
}

pub fn redact_value(val: &mut Value, secrets: &[String]) {
    if secrets.is_empty() {
        return;
    }
    match val {
        Value::String(s) => {
            *s = redact_text(s, secrets);
        }
        Value::Array(items) => {
            for item in items {
                redact_value(item, secrets);
            }
        }
        Value::Object(map) => {
            let skip_image_data = is_encoded_image_payload(map);
            for (key, v) in map.iter_mut() {
                if skip_image_data && key == "data" {
                    continue;
                }
                redact_value(v, secrets);
            }
        }
        _ => {}
    }
}

fn is_encoded_image_payload(map: &Map<String, Value>) -> bool {
    let Some(mime) = map.get("mimeType").and_then(Value::as_str) else {
        return false;
    };
    let Some(data) = map.get("data").and_then(Value::as_str) else {
        return false;
    };
    is_valid_raster_image_base64(mime, data)
}

fn is_valid_raster_image_base64(mime: &str, data: &str) -> bool {
    if data.is_empty() {
        return false;
    }
    let media_type = mime
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else {
        return false;
    };
    match media_type.as_str() {
        "image/jpeg" | "image/jpg" => bytes.starts_with(&[0xFF, 0xD8, 0xFF]),
        "image/png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "image/webp" => bytes.get(..4) == Some(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"),
        "image/gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_value_preserves_inline_screenshot_base64_and_redacts_text() {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend((0..66_000usize).map(|i| ((i.wrapping_mul(37) ^ (i >> 2)) & 0xFF) as u8));
        let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
        assert!(b64.len() > 66_450);

        let colliding_cvc = b64.get(66_442..66_445).unwrap().to_owned();
        let secrets = vec!["s3cr3t-pass".to_owned(), colliding_cvc.clone()];

        let mut payload = json!({
            "ok": true,
            "mimeType": "image/png",
            "data": b64,
            "value": {
                "title": format!("Window s3cr3t-pass {colliding_cvc}"),
                "screenshot": {
                    "mimeType": "image/png",
                    "data": b64,
                }
            }
        });
        redact_value(&mut payload, &secrets);

        assert_eq!(payload["data"].as_str(), Some(b64.as_str()));
        assert_eq!(
            payload["value"]["screenshot"]["data"].as_str(),
            Some(b64.as_str())
        );
        assert!(!payload["value"]["title"]
            .as_str()
            .unwrap()
            .contains("s3cr3t-pass"));
        assert!(!payload["value"]["title"]
            .as_str()
            .unwrap()
            .contains(&colliding_cvc));

        let mut forged = json!({
            "mimeType": "image/png",
            "data": "plaintext s3cr3t-pass",
        });
        redact_value(&mut forged, &secrets);
        assert!(!forged["data"].as_str().unwrap().contains("s3cr3t-pass"));
    }
}
