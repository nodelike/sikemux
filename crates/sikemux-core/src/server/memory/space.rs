//! Project Model Memory Tree substrate (`.sikemux/space/memory/` + `index.md`) and
//! deterministic zero-LLM hygiene linting (index size, broken links, secrets).

use std::path::{Component, Path, PathBuf};

use serde::Serialize;

use crate::sessions::asked::may_hold_secret;

pub(crate) const SPACE_MEMORY_REL: &str = ".sikemux/space/memory";
pub(crate) const INDEX_FILE: &str = "index.md";
pub(crate) const MAX_INDEX_LINES: usize = 200;
const MAX_SCAN_FILES: usize = 500;
const MAX_REPORTED_ISSUES: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BrokenLink {
    pub file: String,
    pub line: usize,
    pub target: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SecretHit {
    pub file: String,
    pub line: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpaceLint {
    pub file_count: usize,
    pub has_index: bool,
    pub index_lines: usize,
    pub index_over_limit: bool,
    pub broken_links: Vec<BrokenLink>,
    pub secret_hits: Vec<SecretHit>,
}

impl SpaceLint {
    pub(crate) fn has_issues(&self) -> bool {
        !self.has_index
            || self.index_over_limit
            || !self.broken_links.is_empty()
            || !self.secret_hits.is_empty()
    }
}

pub(crate) fn memory_dir(project: &Path) -> PathBuf {
    project.join(SPACE_MEMORY_REL)
}

/// Scans `.sikemux/space/memory/` when present. Returns `None` when the project has no memory tree.
pub(crate) fn lint(project: &Path) -> Option<SpaceLint> {
    let root = memory_dir(project);
    if !root.is_dir() {
        return None;
    }
    let mut files = Vec::new();
    collect_markdown_files(&root, &root, &mut files);
    files.sort();

    let mut report = SpaceLint {
        file_count: files.len(),
        ..SpaceLint::default()
    };

    for (rel, full) in files {
        let Ok(content) = std::fs::read_to_string(&full) else {
            continue;
        };
        if rel == INDEX_FILE {
            report.has_index = true;
            let count = content.lines().count();
            report.index_lines = count;
            report.index_over_limit = count > MAX_INDEX_LINES;
        }
        lint_file(project, &root, &full, &rel, &content, &mut report);
    }

    Some(report)
}

pub(crate) fn brief_line(project: &str) -> Option<String> {
    let project_dir = Path::new(project);
    let report = lint(project_dir)?;
    let index_rel = format!("{SPACE_MEMORY_REL}/{INDEX_FILE}");
    let mut out = format!(
        "Project memory tree: {index_rel} ({} {}). Read {index_rel} for durable project notes; keep it under {MAX_INDEX_LINES} lines.",
        report.file_count,
        if report.file_count == 1 {
            "file"
        } else {
            "files"
        }
    );
    if report.has_issues() {
        let mut notes = Vec::new();
        if !report.has_index {
            notes.push(format!("missing {index_rel}"));
        } else if report.index_over_limit {
            notes.push(format!(
                "{index_rel} has {} lines (limit {MAX_INDEX_LINES})",
                report.index_lines
            ));
        }
        if !report.broken_links.is_empty() {
            let sample: Vec<String> = report
                .broken_links
                .iter()
                .take(MAX_REPORTED_ISSUES)
                .map(|b| format!("{}:{} -> {}", b.file, b.line, b.target))
                .collect();
            let extra = report.broken_links.len().saturating_sub(sample.len());
            let suffix = if extra > 0 {
                format!(" (+{extra} more)")
            } else {
                String::new()
            };
            notes.push(format!(
                "{} broken link(s): {}{suffix}",
                report.broken_links.len(),
                sample.join(", ")
            ));
        }
        if !report.secret_hits.is_empty() {
            let sample: Vec<String> = report
                .secret_hits
                .iter()
                .take(MAX_REPORTED_ISSUES)
                .map(|s| format!("{}:{}", s.file, s.line))
                .collect();
            let extra = report.secret_hits.len().saturating_sub(sample.len());
            let suffix = if extra > 0 {
                format!(" (+{extra} more)")
            } else {
                String::new()
            };
            notes.push(format!(
                "{} possible secret(s) detected at {}{suffix} (remove or move to Vault)",
                report.secret_hits.len(),
                sample.join(", ")
            ));
        }
        out.push_str("\nMemory tree lint: ");
        out.push_str(&notes.join("; "));
        out.push('.');
    }
    Some(out)
}

pub(crate) fn list_summary(project: &str) -> Option<serde_json::Value> {
    let report = lint(Path::new(project))?;
    Some(serde_json::json!({
        "path": SPACE_MEMORY_REL,
        "index": format!("{SPACE_MEMORY_REL}/{INDEX_FILE}"),
        "maxIndexLines": MAX_INDEX_LINES,
        "fileCount": report.file_count,
        "hasIndex": report.has_index,
        "indexLines": report.index_lines,
        "indexOverLimit": report.index_over_limit,
        "brokenLinks": report.broken_links,
        "secretHits": report.secret_hits,
    }))
}

fn collect_markdown_files(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    if out.len() >= MAX_SCAN_FILES {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    paths.sort();
    for path in paths {
        if out.len() >= MAX_SCAN_FILES {
            return;
        }
        if path.is_dir() {
            collect_markdown_files(root, &path, out);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
        {
            if let Ok(rel) = path.strip_prefix(root) {
                let rel = rel.to_string_lossy().replace('\\', "/");
                out.push((rel, path));
            }
        }
    }
}

fn lint_file(
    project: &Path,
    memory_root: &Path,
    file_path: &Path,
    rel_file: &str,
    content: &str,
    report: &mut SpaceLint,
) {
    let file_dir = file_path.parent().unwrap_or(memory_root);
    let mut in_fence = false;
    for (idx, line) in content.lines().enumerate() {
        let line_no = idx + 1;
        if may_hold_secret(line) {
            report.secret_hits.push(SecretHit {
                file: rel_file.to_owned(),
                line: line_no,
            });
        }
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let stripped = strip_inline_code(line);
        for target in extract_markdown_links(&stripped) {
            if !resolve_link(project, memory_root, file_dir, &target, false) {
                report.broken_links.push(BrokenLink {
                    file: rel_file.to_owned(),
                    line: line_no,
                    target,
                });
            }
        }
        for target in extract_wikilinks(&stripped) {
            if !resolve_link(project, memory_root, file_dir, &target, true) {
                report.broken_links.push(BrokenLink {
                    file: rel_file.to_owned(),
                    line: line_no,
                    target,
                });
            }
        }
    }
}

fn strip_inline_code(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_code = false;
    for ch in line.chars() {
        if ch == '`' {
            in_code = !in_code;
        } else if !in_code {
            out.push(ch);
        }
    }
    out
}

fn extract_markdown_links(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes.get(i) == Some(&b']') && bytes.get(i + 1) == Some(&b'(') {
            let start = i + 2;
            let mut end = start;
            let mut depth = 1usize;
            while let Some(&b) = bytes.get(end) {
                match b {
                    b'(' => depth += 1,
                    b')' => depth -= 1,
                    _ => {}
                }
                if depth == 0 {
                    break;
                }
                end += 1;
            }
            if depth == 0 && end > start {
                if let Some(raw) = line.get(start..end).map(str::trim) {
                    let target = raw
                        .split_whitespace()
                        .next()
                        .unwrap_or("")
                        .trim_matches(|c| c == '<' || c == '>');
                    if !target.is_empty() && !is_external_or_anchor(target) {
                        out.push(target.to_owned());
                    }
                }
                i = end + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn extract_wikilinks(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = line;
    while let Some((_, after)) = rest.split_once("[[") {
        let Some((inside, tail)) = after.split_once("]]") else {
            break;
        };
        let target = inside.trim().split('|').next().unwrap_or("").trim();
        if !target.is_empty() && !is_external_or_anchor(target) {
            out.push(target.to_owned());
        }
        rest = tail;
    }
    out
}

fn is_external_or_anchor(target: &str) -> bool {
    target.starts_with('#')
        || target.starts_with("http://")
        || target.starts_with("https://")
        || target.starts_with("mailto:")
        || target.starts_with("file://")
        || target.starts_with("conversation://")
        || target.contains("://")
}

fn resolve_link(
    project: &Path,
    memory_root: &Path,
    file_dir: &Path,
    raw: &str,
    wikilink: bool,
) -> bool {
    let clean = raw
        .split(['#', '?'])
        .next()
        .unwrap_or("")
        .trim()
        .trim_start_matches("./");
    if clean.is_empty() {
        return true;
    }
    if Path::new(clean).is_absolute() {
        return false;
    }
    let rel = Path::new(clean);
    if rel
        .components()
        .any(|c| matches!(c, Component::RootDir | Component::Prefix(_)))
    {
        return false;
    }
    let candidates = [file_dir.join(rel), memory_root.join(rel), project.join(rel)];
    if candidates.iter().any(|p| p.exists()) {
        return true;
    }
    if wikilink && rel.extension().is_none() {
        let with_md = format!("{clean}.md");
        return [
            file_dir.join(&with_md),
            memory_root.join(&with_md),
            project.join(&with_md),
        ]
        .iter()
        .any(|p| p.exists());
    }
    false
}
