//! Deterministic 3-layer local scrubber for bug reports and diagnostics.
//!
//! Layer 1: Dynamic host/workspace literals (HOME, OS username, hostname, active workspace root,
//! git remote URL, `owner/repo` slug, active branch, project title).
//! Layer 2: Locally stored Agentic Vault values via `agent_vault::crypto::redaction_tokens`.
//! Layer 3: Pattern & entropy scrubbing via `server::pii_scrub` and
//! `sikemux_agents::sessions::asked::{may_hold_secret, may_hold_pii}`.

use std::collections::BTreeSet;
use std::path::Path;

use sikemux_agents::sessions::asked::{may_hold_pii, may_hold_secret};

use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

#[derive(Clone, Debug, Default)]
pub(crate) struct ScrubContext {
    pub(crate) home: Option<String>,
    pub(crate) username: Option<String>,
    pub(crate) hostnames: Vec<String>,
    pub(crate) workspace_roots: Vec<String>,
    pub(crate) git_remotes: Vec<String>,
    pub(crate) repo_slugs: Vec<String>,
    pub(crate) branch: Option<String>,
    pub(crate) project_title: Option<String>,
    pub(crate) vault_tokens: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScrubResult {
    pub(crate) text: String,
    pub(crate) redactions_count: u32,
    pub(crate) categories: Vec<String>,
}

#[derive(Default)]
pub(crate) struct ScrubAccumulator {
    redactions_count: u32,
    categories: BTreeSet<String>,
}

impl ScrubAccumulator {
    pub(crate) fn scrub(&mut self, text: &str, ctx: &ScrubContext) -> String {
        let res = scrub(text, ctx);
        self.redactions_count = self.redactions_count.saturating_add(res.redactions_count);
        for cat in res.categories {
            self.categories.insert(cat);
        }
        res.text
    }

    pub(crate) fn count(&self) -> u32 {
        self.redactions_count
    }

    pub(crate) fn categories(&self) -> Vec<String> {
        self.categories.iter().cloned().collect()
    }
}

impl ScrubContext {
    pub(crate) fn gather(core: &Core, agent_id: Option<&str>, project: Option<&str>) -> Self {
        let home = sikemux_process::paths::home()
            .map(|p| p.to_string_lossy().into_owned())
            .filter(|s| s.len() >= 2);
        let username = std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .ok()
            .map(|u| u.trim().to_owned())
            .filter(|u| !u.is_empty())
            .or_else(|| {
                home.as_deref()
                    .and_then(|h| Path::new(h).file_name())
                    .and_then(|n| n.to_str())
                    .map(str::to_owned)
            });

        let mut hostnames = Vec::new();
        let host_name = super::host::info().name;
        if !host_name.trim().is_empty() {
            hostnames.push(host_name);
        }
        for var in ["HOSTNAME", "COMPUTERNAME"] {
            if let Ok(val) = std::env::var(var) {
                let trimmed = val.trim();
                if !trimmed.is_empty() && !hostnames.iter().any(|h| h == trimmed) {
                    hostnames.push(trimmed.to_owned());
                }
            }
        }

        let agent = agent_id.and_then(|id| core.workspaces().agent(id));
        let active_project = project
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_owned)
            .or_else(|| agent.as_ref().map(|a| a.project.clone()));

        let mut workspace_roots = Vec::new();
        let mut push_root = |raw: &str| {
            let trimmed = raw.trim().trim_end_matches(['/', '\\']);
            if trimmed.len() >= 3 && !workspace_roots.iter().any(|r| r == trimmed) {
                workspace_roots.push(trimmed.to_owned());
            }
            if let Ok(real) = sikemux_process::files::real_path(Path::new(trimmed)) {
                let real_str = real.to_string_lossy();
                let real_trimmed = real_str.trim_end_matches(['/', '\\']);
                if real_trimmed.len() >= 3 && !workspace_roots.iter().any(|r| r == real_trimmed) {
                    workspace_roots.push(real_trimmed.to_owned());
                }
            }
        };
        if let Some(ref a) = agent {
            push_root(&a.cwd.to_string_lossy());
            push_root(&a.project);
        }
        if let Some(ref proj) = active_project {
            push_root(proj);
        }
        for p in core.workspaces().project_paths() {
            push_root(&p.to_string_lossy());
        }

        let mut git_remotes = Vec::new();
        let mut repo_slugs = Vec::new();
        let mut branch = None;
        let git_probe_path = agent
            .as_ref()
            .map(|a| a.cwd.as_path())
            .or_else(|| active_project.as_deref().map(Path::new));
        if let Some(probe_path) = git_probe_path {
            if probe_path.exists() {
                for url in crate::git::remote::remote_urls(probe_path) {
                    let trimmed = url.trim().to_owned();
                    if trimmed.len() >= 6 && !git_remotes.contains(&trimmed) {
                        if let Some(slug) = extract_repo_slug(&trimmed) {
                            if !repo_slugs.contains(&slug) {
                                repo_slugs.push(slug);
                            }
                        }
                        if let Some(stripped) = trimmed.strip_suffix(".git") {
                            let stripped = stripped.to_owned();
                            if !git_remotes.contains(&stripped) {
                                git_remotes.push(stripped);
                            }
                        }
                        git_remotes.push(trimmed);
                    }
                }
                branch = sikemux_repo::server::worktree::published::branch_of(probe_path);
            }
        }

        let project_title = active_project.as_deref().and_then(|proj| {
            let proj_path = Path::new(proj);
            core.workspaces()
                .projects()
                .into_iter()
                .find(|p| p.path == proj_path)
                .map(|p| p.name)
                .or_else(|| {
                    proj_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(str::to_owned)
                })
        });

        let vault_tokens = core.agent_vault().redaction_tokens();

        Self {
            home,
            username,
            hostnames,
            workspace_roots,
            git_remotes,
            repo_slugs,
            branch,
            project_title,
            vault_tokens,
        }
    }
}

pub(crate) fn extract_repo_slug(remote: &str) -> Option<String> {
    let trimmed = remote.trim().trim_end_matches('/').trim_end_matches(".git");
    let path_part = if let Some((_, rest)) = trimmed.split_once("://") {
        rest.split_once('/').map(|(_, p)| p)?
    } else if let Some((_, rest)) = trimmed.split_once(':') {
        rest
    } else {
        return None;
    };
    let segments: Vec<&str> = path_part.split('/').filter(|s| !s.is_empty()).collect();
    if let [.., owner, repo] = segments.as_slice() {
        let slug = format!("{owner}/{repo}");
        if slug.len() >= 4 {
            return Some(slug);
        }
    }
    None
}

pub(crate) fn scrub(text: &str, ctx: &ScrubContext) -> ScrubResult {
    let mut out = text.to_owned();
    let mut count = 0u32;
    let mut categories = BTreeSet::new();

    // Layer 1: Dynamic host & workspace literals (longest paths before shorter prefixes).
    let mut roots = ctx.workspace_roots.clone();
    sikemux_base::sort::by(&mut roots, |a, b| {
        b.len().cmp(&a.len()).then_with(|| a.cmp(b))
    });
    roots.dedup();
    for root in &roots {
        if root.len() >= 3 {
            replace_exact(
                &mut out,
                root,
                "<workspace>",
                "paths",
                &mut count,
                &mut categories,
            );
        }
    }

    if let Some(ref home) = ctx.home {
        let trimmed = home.trim_end_matches(['/', '\\']);
        if trimmed.len() >= 3 {
            replace_exact(
                &mut out,
                trimmed,
                "<home>",
                "paths",
                &mut count,
                &mut categories,
            );
        }
    }

    let mut remotes = ctx.git_remotes.clone();
    sikemux_base::sort::by(&mut remotes, |a, b| {
        b.len().cmp(&a.len()).then_with(|| a.cmp(b))
    });
    remotes.dedup();
    for remote in &remotes {
        if remote.len() >= 6 {
            replace_exact(
                &mut out,
                remote,
                "<repo>",
                "workspace",
                &mut count,
                &mut categories,
            );
        }
    }

    let mut slugs = ctx.repo_slugs.clone();
    sikemux_base::sort::by(&mut slugs, |a, b| {
        b.len().cmp(&a.len()).then_with(|| a.cmp(b))
    });
    slugs.dedup();
    for slug in &slugs {
        if slug.len() >= 4 && !slug.eq_ignore_ascii_case("nodelike/sikemux") {
            replace_exact(
                &mut out,
                slug,
                "<repo>",
                "workspace",
                &mut count,
                &mut categories,
            );
        }
    }

    if let Some(ref branch) = ctx.branch {
        let b = branch.trim();
        if b.len() >= 3 && !is_generic_branch(b) {
            replace_bounded(
                &mut out,
                b,
                "<branch>",
                "workspace",
                &mut count,
                &mut categories,
            );
        }
    }

    if let Some(ref title) = ctx.project_title {
        let t = title.trim();
        if t.len() >= 4 && !t.eq_ignore_ascii_case("sikemux") {
            replace_bounded(
                &mut out,
                t,
                "<workspace>",
                "workspace",
                &mut count,
                &mut categories,
            );
        }
    }

    let mut hostnames = ctx.hostnames.clone();
    sikemux_base::sort::by(&mut hostnames, |a, b| {
        b.len().cmp(&a.len()).then_with(|| a.cmp(b))
    });
    hostnames.dedup();
    for host in &hostnames {
        let h = host.trim();
        if h.len() >= 3 && !h.eq_ignore_ascii_case("localhost") {
            replace_bounded(&mut out, h, "<host>", "paths", &mut count, &mut categories);
        }
    }

    if let Some(ref user) = ctx.username {
        let u = user.trim();
        if u.len() >= 3 && !is_generic_username(u) {
            replace_bounded(&mut out, u, "<user>", "paths", &mut count, &mut categories);
        }
    }

    // Layer 2: Vault literals (sorted longest-first by VaultStore::local_redaction_tokens).
    let mut vault_tokens = ctx.vault_tokens.clone();
    sikemux_base::sort::by(&mut vault_tokens, |a, b| {
        b.len().cmp(&a.len()).then_with(|| a.cmp(b))
    });
    vault_tokens.dedup();
    for token in &vault_tokens {
        if token.chars().count() >= 3 {
            replace_exact(
                &mut out,
                token,
                "<redacted>",
                "vault",
                &mut count,
                &mut categories,
            );
        }
    }

    // Layer 3a: Regex PII/secret scrubber (shared with crash_reports patterns).
    let pii = super::pii_scrub::scrub_pii(&out);
    out = pii.text;
    count = count.saturating_add(pii.redactions_count);
    for cat in pii.categories {
        categories.insert(cat.to_owned());
    }

    // Layer 3b: Entropy / heuristic secret & PII check via sikemux-agents::sessions::asked.
    out = scrub_with_asked_heuristics(&out, &mut count, &mut categories);

    ScrubResult {
        text: out,
        redactions_count: count,
        categories: categories.into_iter().collect(),
    }
}

fn is_generic_branch(branch: &str) -> bool {
    matches!(
        branch.to_ascii_lowercase().as_str(),
        "main" | "master" | "head" | "dev" | "develop" | "trunk" | "release"
    )
}

fn is_generic_username(user: &str) -> bool {
    matches!(
        user.to_ascii_lowercase().as_str(),
        "root" | "user" | "admin" | "guest" | "runner" | "sikemux"
    )
}

fn replace_exact(
    text: &mut String,
    needle: &str,
    replacement: &str,
    category: &str,
    count: &mut u32,
    categories: &mut BTreeSet<String>,
) {
    if needle.is_empty() || needle == replacement {
        return;
    }
    let hits = text.matches(needle).count();
    if hits > 0 {
        *text = text.replace(needle, replacement);
        *count = count.saturating_add(hits as u32);
        categories.insert(category.to_owned());
    }
}

fn is_boundary(ch: Option<char>) -> bool {
    match ch {
        None => true,
        Some(c) => !c.is_ascii_alphanumeric(),
    }
}

fn replace_bounded(
    text: &mut String,
    needle: &str,
    replacement: &str,
    category: &str,
    count: &mut u32,
    categories: &mut BTreeSet<String>,
) {
    if needle.is_empty() || needle == replacement {
        return;
    }
    let mut result = String::with_capacity(text.len());
    let mut cursor = 0usize;
    let mut hits = 0u32;
    while let Some(rel) = text.get(cursor..).and_then(|s| s.find(needle)) {
        let start = cursor + rel;
        let end = start + needle.len();
        let before = text.get(..start).and_then(|s| s.chars().next_back());
        let after = text.get(end..).and_then(|s| s.chars().next());
        if is_boundary(before) && is_boundary(after) {
            if let Some(prefix) = text.get(cursor..start) {
                result.push_str(prefix);
            }
            result.push_str(replacement);
            hits = hits.saturating_add(1);
            cursor = end;
        } else {
            let next_cursor = start + needle.chars().next().map_or(1, char::len_utf8);
            if let Some(prefix) = text.get(cursor..next_cursor) {
                result.push_str(prefix);
            }
            cursor = next_cursor;
        }
    }
    if hits > 0 {
        if let Some(tail) = text.get(cursor..) {
            result.push_str(tail);
        }
        *text = result;
        *count = count.saturating_add(hits);
        categories.insert(category.to_owned());
    }
}

fn is_placeholder_or_safe_source(token: &str) -> bool {
    if token.starts_with('<') && token.ends_with('>') {
        return true;
    }
    [
        "crates/", "app/", "helpers/", "mobile/", "server/", "tools/",
    ]
    .iter()
    .any(|prefix| token.starts_with(prefix))
}

fn scrub_with_asked_heuristics(
    text: &str,
    count: &mut u32,
    categories: &mut BTreeSet<String>,
) -> String {
    let mut out_lines = Vec::new();
    for line in text.split('\n') {
        if !may_hold_secret(line) && !may_hold_pii(line) {
            out_lines.push(line.to_owned());
            continue;
        }
        let mut scrubbed = scrub_tokens_in_line(line, count, categories);
        if may_hold_secret(&scrubbed) {
            if let Some((lhs, _)) = scrubbed.split_once('=') {
                scrubbed = format!("{lhs}=<redacted>");
            } else if let Some((lhs, _)) = scrubbed.split_once(':') {
                scrubbed = format!("{lhs}: <redacted>");
            } else {
                scrubbed = "<redacted>".to_owned();
            }
            *count = count.saturating_add(1);
            categories.insert("secrets".to_owned());
        } else if may_hold_pii(&scrubbed) {
            scrubbed = redact_phone_numbers(&scrubbed, count, categories);
            if may_hold_pii(&scrubbed) {
                scrubbed = "<pii-redacted>".to_owned();
                *count = count.saturating_add(1);
                categories.insert("pii".to_owned());
            }
        }
        out_lines.push(scrubbed);
    }
    out_lines.join("\n")
}

fn scrub_tokens_in_line(line: &str, count: &mut u32, categories: &mut BTreeSet<String>) -> String {
    let mut out = String::with_capacity(line.len());
    let mut cursor = 0usize;
    let bytes = line.as_bytes();
    while cursor < bytes.len() {
        let ws_start = cursor;
        while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
            cursor += 1;
        }
        if let Some(ws) = line.get(ws_start..cursor) {
            out.push_str(ws);
        }
        let tok_start = cursor;
        while bytes.get(cursor).is_some_and(|b| !b.is_ascii_whitespace()) {
            cursor += 1;
        }
        if tok_start == cursor {
            break;
        }
        let Some(raw) = line.get(tok_start..cursor) else {
            break;
        };
        let trimmed = raw.trim_matches(|c: char| {
            matches!(
                c,
                '"' | '\'' | '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';' | '<' | '>'
            )
        });
        if !trimmed.is_empty()
            && !is_placeholder_or_safe_source(trimmed)
            && may_hold_secret(trimmed)
        {
            out.push_str(&raw.replace(trimmed, "<redacted>"));
            *count = count.saturating_add(1);
            categories.insert("secrets".to_owned());
        } else {
            out.push_str(raw);
        }
    }
    out
}

fn redact_phone_numbers(line: &str, count: &mut u32, categories: &mut BTreeSet<String>) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0usize;
    while let Some(&b) = bytes.get(i) {
        if b == b'+' || b == b'(' || b.is_ascii_digit() {
            let preceded_by_word = i
                .checked_sub(1)
                .and_then(|p| bytes.get(p))
                .is_some_and(|&c| c.is_ascii_alphanumeric() || c == b'_' || c == b'/');
            if !preceded_by_word {
                let mut end = i;
                let mut last_digit = i;
                let mut digits = 0usize;
                let mut has_sep = false;
                let mut has_plus = b == b'+';
                while let Some(&c) = bytes.get(end) {
                    if c.is_ascii_digit() {
                        digits += 1;
                        end += 1;
                        last_digit = end;
                    } else if matches!(c, b' ' | b'-' | b'(' | b')') || (c == b'+' && end == i) {
                        if c != b'+' {
                            has_sep = true;
                        }
                        if c == b'+' {
                            has_plus = true;
                        }
                        end += 1;
                    } else {
                        break;
                    }
                }
                let followed_by_word = bytes.get(last_digit).is_some_and(u8::is_ascii_alphabetic);
                let candidate = line.get(i..last_digit).unwrap_or("").trim();
                let looks_iso_date = candidate.len() == 10
                    && candidate.as_bytes().get(4) == Some(&b'-')
                    && candidate.as_bytes().get(7) == Some(&b'-');
                if !followed_by_word
                    && !looks_iso_date
                    && (has_plus || has_sep)
                    && (10..=15).contains(&digits)
                {
                    out.push_str("<phone>");
                    *count = count.saturating_add(1);
                    categories.insert("pii".to_owned());
                    i = last_digit;
                    continue;
                }
            }
        }
        let Some(ch) = line.get(i..).and_then(|s| s.chars().next()) else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_layer_scrubber_strips_home_user_repo_branch_vault_and_secrets() {
        let ctx = ScrubContext {
            home: Some("/Users/kishore".into()),
            username: Some("kishore".into()),
            hostnames: vec!["throne.local".into()],
            workspace_roots: vec!["/Users/kishore/proj/secret-client-app".into()],
            git_remotes: vec!["https://github.com/acme-corp/secret-client-app.git".into()],
            repo_slugs: vec!["acme-corp/secret-client-app".into()],
            branch: Some("feat/private-billing-rewrite".into()),
            project_title: Some("secret-client-app".into()),
            vault_tokens: vec![
                "SuperSecretVaultPass!42".into(),
                "4242 4242 4242 1234".into(),
            ],
        };
        let raw = concat!(
            "Failed in /Users/kishore/proj/secret-client-app/src/main.rs on host throne.local\n",
            "Home config: /Users/kishore/.config/sikemux/core.sock user kishore\n",
            "Remote: https://github.com/acme-corp/secret-client-app.git (acme-corp/secret-client-app) on branch feat/private-billing-rewrite\n",
            "Vault leaked SuperSecretVaultPass!42 and card 4242 4242 4242 1234\n",
            "Email: alice.smith@acme-corp.io\n",
            "Header: Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.signature12345678\n",
            "Key: sk-proj-abcdefghijklmnopqrstuvwxyz123456\n",
            "Phone: +1 (555) 234-5678\n",
            "Keep crate path: crates/sikemux-core/src/server/bug_reports.rs"
        );

        let res = scrub(raw, &ctx);
        assert!(
            res.redactions_count >= 10,
            "expected >=10 redactions, got {}",
            res.redactions_count
        );
        for forbidden in [
            "/Users/kishore",
            "kishore",
            "throne.local",
            "secret-client-app",
            "acme-corp/secret-client-app",
            "feat/private-billing-rewrite",
            "SuperSecretVaultPass!42",
            "4242 4242 4242 1234",
            "alice.smith@acme-corp.io",
            "eyJhbGciOiJIUzI1NiJ9",
            "sk-proj-abcdefghijklmnopqrstuvwxyz123456",
            "555) 234-5678",
        ] {
            assert!(
                !res.text.contains(forbidden),
                "scrubbed output still leaked `{forbidden}`:\n{}",
                res.text
            );
        }
        assert!(
            res.text.contains("<workspace>/src/main.rs"),
            "workspace placeholder missing:\n{}",
            res.text
        );
        assert!(
            res.text.contains("<home>/.config/sikemux/core.sock"),
            "home placeholder missing:\n{}",
            res.text
        );
        assert!(
            res.text.contains("<repo>"),
            "repo placeholder missing:\n{}",
            res.text
        );
        assert!(
            res.text.contains("<branch>"),
            "branch placeholder missing:\n{}",
            res.text
        );
        assert!(
            res.text
                .contains("crates/sikemux-core/src/server/bug_reports.rs"),
            "crate source path should survive:\n{}",
            res.text
        );
        for expected_cat in ["paths", "workspace", "vault", "emails", "secrets"] {
            assert!(
                res.categories.iter().any(|c| c == expected_cat),
                "missing category `{expected_cat}` in {:?}",
                res.categories
            );
        }
    }

    #[test]
    fn generic_branch_and_normal_prose_stay_readable() {
        let ctx = ScrubContext {
            home: Some("/Users/dev".into()),
            username: Some("dev".into()),
            branch: Some("main".into()),
            project_title: Some("sikemux".into()),
            ..Default::default()
        };
        let raw = "Terminal scrollback flickers on main when running sikemux";
        let res = scrub(raw, &ctx);
        assert_eq!(res.text, raw);
        assert_eq!(res.redactions_count, 0);
        assert!(res.categories.is_empty());
    }
}
