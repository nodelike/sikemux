//! One-way disposable local Markdown mirror of Sikemux's canonical research database.
//!
//! Layout under OS cache root (`sikemux_process::paths::cache_dir()`):
//! - macOS: `<cache>/mirrors.noindex/<server_hash>/<scope_hash>/`
//! - Linux: `<cache>/mirrors/<server_hash>/<scope_hash>/`
//! - Windows: `<cache>\mirrors\<server_hash>\<scope_hash>\`
//!
//! Every projected file is read-only (`0400`; `sources/trusted/` is `0500` at rest) and strictly
//! one-way: agents read via native `rg`/`read_file` while mutations always go through `research`
//! tools. `external_untrusted` source bodies are NEVER written to disk so native file reads cannot
//! bypass `TaintRegistry::mark_untrusted`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use sikemux_process::files::write_atomic;
use sikemux_process::sync::Locked;
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use super::research::{ClaimStatus, TopicCard, TOPIC_CARD_KIND};
use super::sources::{
    get_source_conn, list_sources_conn, resolve_project_source_scopes,
    strip_prompt_smuggling_unicode, SourceSummary, TrustClass,
};
use super::PERSONAL;
use crate::cloud_state::{Redactor, Scope};
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::Core;

/// Internal `stores` table row key holding the local-only random 32-byte mirror host salt.
/// Excluded from `Db::load` and `cloud_state::brain::read_memory_snapshot`.
pub(crate) const MIRROR_HOST_SALT_KEY: &str = "__sikemux_mirror_host_salt__";

const MIRROR_HASH_DOMAIN: &[u8] = b"sikemux-mirror-v1:";
const MIRROR_SERVER_DOMAIN: &[u8] = b"sikemux-mirror-v1:server:";
const DEFAULT_SERVER_ID: &str = "primary";
const TOMBSTONE_PREFIX: &str = ".tombstone-";

const MAX_INDEX_LINES: usize = 180;
const MAX_INDEX_TOPICS: usize = 150;
const MAX_SOURCES_CATALOG: usize = 200;

#[cfg(target_os = "macos")]
const MACOS_BACKUP_EXCLUDE_XATTR: &str = "com.apple.metadata:com_apple_backup_excludeItem";
#[cfg(target_os = "macos")]
const MACOS_BACKUP_EXCLUDE_PLIST: &[u8] = &[
    98, 112, 108, 105, 115, 116, 48, 48, 95, 16, 17, 99, 111, 109, 46, 97, 112, 112, 108, 101, 46,
    98, 97, 99, 107, 117, 112, 100, 8, 0, 0, 0, 0, 0, 0, 1, 1, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 28,
];

#[cfg(target_os = "linux")]
const LINUX_CACHEDIR_TAG: &[u8] =
    b"Signature: 8a477f597d28d172789f06886806bc55\n# Created by Sikemux disposable research mirror.\n";

/// Returns the OS-specific mirror root directory (`<cache>/mirrors.noindex` on macOS,
/// `<cache>/mirrors` on Linux and Windows).
pub(crate) fn mirrors_root() -> PathBuf {
    let base = sikemux_process::paths::cache_dir()
        .unwrap_or_else(|| std::env::temp_dir().join("sikemux-cache"));
    mirrors_root_in(&base)
}

pub(crate) fn mirrors_root_in(cache_base: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        cache_base.join("mirrors.noindex")
    }
    #[cfg(not(target_os = "macos"))]
    {
        cache_base.join("mirrors")
    }
}

pub(crate) fn server_id_for_scope(core: &Core, org_id: Option<&str>) -> String {
    if let Some(org) = org_id {
        if let Some(canonical) = sikemux_accounts::CanonicalOrgId::parse(org) {
            if let Some((server, _)) = core.servers().for_org(&canonical) {
                return server.server_id.as_str().to_owned();
            }
            // Keep disconnected org scopes isolated in their own server hash bucket.
            return canonical.server_id().as_str().to_owned();
        }
        return org.trim().to_owned();
    }
    crate::server::shares::default_personal_server(core)
        .server_id
        .as_str()
        .to_owned()
}

/// Computes the 32-hex opaque server hash (`blake3("sikemux-mirror-v1:server:" || salt || server_id)[..16]`).
pub(crate) fn server_hash(salt: &[u8; 32], server_id: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(MIRROR_SERVER_DOMAIN);
    hasher.update(salt);
    hasher.update(b":");
    hasher.update(server_id.as_bytes());
    let digest = hasher.finalize();
    let prefix = digest.as_bytes().get(..16).unwrap_or(digest.as_bytes());
    hex::encode(prefix)
}

/// Computes the 32-hex opaque scope hash (`blake3("sikemux-mirror-v1:" || salt || server_id || scope_id)[..16]`).
pub(crate) fn scope_hash(salt: &[u8; 32], server_id: &str, scope_id: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(MIRROR_HASH_DOMAIN);
    hasher.update(salt);
    hasher.update(b":");
    hasher.update(server_id.as_bytes());
    hasher.update(b":");
    hasher.update(scope_id.as_bytes());
    let digest = hasher.finalize();
    let prefix = digest.as_bytes().get(..16).unwrap_or(digest.as_bytes());
    hex::encode(prefix)
}

pub(crate) fn server_dir_in(cache_base: &Path, salt: &[u8; 32], server_id: &str) -> PathBuf {
    mirrors_root_in(cache_base).join(server_hash(salt, server_id))
}

pub(crate) fn scope_dir_in(
    cache_base: &Path,
    salt: &[u8; 32],
    server_id: &str,
    scope_id: &str,
) -> PathBuf {
    server_dir_in(cache_base, salt, server_id).join(scope_hash(salt, server_id, scope_id))
}

/// Loads or initializes the random 32-byte local-only host salt stored in `memory.sqlite3`'s
/// `stores` table under `MIRROR_HOST_SALT_KEY`.
pub(crate) fn load_or_create_host_salt(conn: &Connection) -> Result<[u8; 32], String> {
    if let Some(salt) = read_host_salt(conn)? {
        return Ok(salt);
    }
    let mut salt = [0u8; 32];
    let u1 = Uuid::new_v4();
    let u2 = Uuid::new_v4();
    for (dst, src) in salt
        .iter_mut()
        .zip(u1.as_bytes().iter().chain(u2.as_bytes().iter()))
    {
        *dst = *src;
    }
    let meta = json!({ "saltHex": hex::encode(salt) }).to_string();
    conn.execute(
        "INSERT OR IGNORE INTO stores(key, meta) VALUES (?1, ?2)",
        params![MIRROR_HOST_SALT_KEY, meta],
    )
    .map_err(|e| format!("failed to persist mirror host salt: {e}"))?;
    read_host_salt(conn)?.ok_or_else(|| "mirror host salt missing after insert".to_owned())
}

pub(crate) fn read_host_salt(conn: &Connection) -> Result<Option<[u8; 32]>, String> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT meta FROM stores WHERE key = ?1",
            params![MIRROR_HOST_SALT_KEY],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| format!("failed to read mirror host salt: {e}"))?;
    let Some(meta_str) = raw else {
        return Ok(None);
    };
    let parsed: Value = serde_json::from_str(&meta_str)
        .map_err(|e| format!("corrupt mirror host salt meta: {e}"))?;
    let Some(hex_str) = parsed.get("saltHex").and_then(Value::as_str) else {
        return Ok(None);
    };
    let bytes = hex::decode(hex_str).map_err(|e| format!("invalid mirror host salt hex: {e}"))?;
    if bytes.len() != 32 {
        return Ok(None);
    }
    let mut salt = [0u8; 32];
    salt.copy_from_slice(&bytes);
    Ok(Some(salt))
}

fn ensure_not_symlink(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!("refusing to follow symlink at {}", path.display()));
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("failed to inspect {}: {err}", path.display())),
    }
}

fn ensure_dir_no_symlinks(base: &Path, target: &Path) -> Result<(), String> {
    ensure_not_symlink(base)?;
    if let Ok(rel) = target.strip_prefix(base) {
        let mut cursor = base.to_path_buf();
        for comp in rel.components() {
            match comp {
                Component::Normal(seg) => {
                    cursor.push(seg);
                    ensure_not_symlink(&cursor)?;
                }
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(format!(
                        "invalid mirror path component: {}",
                        target.display()
                    ));
                }
            }
        }
    } else {
        ensure_not_symlink(target)?;
    }
    Ok(())
}

#[cfg(unix)]
fn verify_dir_nofollow(dir: &Path) -> Result<(), String> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let c_path = CString::new(dir.as_os_str().as_bytes())
        .map_err(|_| format!("invalid NUL in path {}", dir.display()))?;
    // SAFETY: `c_path` is NUL-terminated; `O_NOFOLLOW | O_DIRECTORY | O_RDONLY` validates `dir`
    // without following symlinks and we immediately close the returned fd.
    let fd = unsafe {
        libc::open(
            c_path.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW,
        )
    };
    if fd < 0 {
        let err = std::io::Error::last_os_error();
        return Err(format!(
            "symlink-safe open failed for {}: {err}",
            dir.display()
        ));
    }
    // SAFETY: `fd` is an open file descriptor returned by `libc::open` above.
    unsafe {
        libc::close(fd);
    }
    Ok(())
}

#[cfg(not(unix))]
fn verify_dir_nofollow(dir: &Path) -> Result<(), String> {
    ensure_not_symlink(dir)?;
    let meta = fs::symlink_metadata(dir)
        .map_err(|e| format!("failed to inspect dir {}: {e}", dir.display()))?;
    if !meta.is_dir() {
        return Err(format!("expected directory at {}", dir.display()));
    }
    Ok(())
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|e| format!("failed to chmod {:o} {}: {e}", mode, path.display()))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> Result<(), String> {
    Ok(())
}

#[cfg(target_os = "macos")]
fn apply_os_exclusions(dir: &Path, is_root: bool) {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    if is_root {
        let sentinel = dir.join(".metadata_never_index");
        if ensure_not_symlink(&sentinel).is_ok() && !sentinel.exists() {
            let _ = write_atomic(&sentinel, b"", true);
        }
    }
    if let (Ok(c_path), Ok(c_name)) = (
        CString::new(dir.as_os_str().as_bytes()),
        CString::new(MACOS_BACKUP_EXCLUDE_XATTR),
    ) {
        // SAFETY: `c_path` and `c_name` are NUL-terminated; `MACOS_BACKUP_EXCLUDE_PLIST` is a
        // valid constant slice; `XATTR_NOFOLLOW` prevents traversing symlinks.
        unsafe {
            let _ = libc::setxattr(
                c_path.as_ptr(),
                c_name.as_ptr(),
                MACOS_BACKUP_EXCLUDE_PLIST.as_ptr().cast(),
                MACOS_BACKUP_EXCLUDE_PLIST.len(),
                0,
                libc::XATTR_NOFOLLOW,
            );
        }
    }
}

#[cfg(target_os = "linux")]
fn apply_os_exclusions(dir: &Path, is_root: bool) {
    if is_root {
        let tag = dir.join("CACHEDIR.TAG");
        if ensure_not_symlink(&tag).is_ok() && !tag.exists() {
            let _ = write_atomic(&tag, LINUX_CACHEDIR_TAG, true);
        }
        let nobackup = dir.join(".nobackup");
        if ensure_not_symlink(&nobackup).is_ok() && !nobackup.exists() {
            let _ = write_atomic(&nobackup, b"", true);
        }
    }
}

#[cfg(windows)]
fn apply_os_exclusions(dir: &Path, _is_root: bool) {
    use std::os::windows::ffi::OsStrExt;

    const FILE_ATTRIBUTE_NOT_CONTENT_INDEXED: u32 = 0x0000_2000;
    const INVALID_FILE_ATTRIBUTES: u32 = u32::MAX;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileAttributesW(lp_file_name: *const u16) -> u32;
        fn SetFileAttributesW(lp_file_name: *const u16, dw_file_attributes: u32) -> i32;
    }

    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: `wide` is NUL-terminated UTF-16 path.
    unsafe {
        let attrs = GetFileAttributesW(wide.as_ptr());
        if attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_NOT_CONTENT_INDEXED) == 0 {
            let _ = SetFileAttributesW(wide.as_ptr(), attrs | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED);
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn apply_os_exclusions(_dir: &Path, _is_root: bool) {}

fn ensure_secure_dir(base: &Path, dir: &Path, is_root: bool) -> Result<(), String> {
    ensure_dir_no_symlinks(base, dir)?;
    fs::create_dir_all(dir)
        .map_err(|e| format!("failed to create mirror dir {}: {e}", dir.display()))?;
    verify_dir_nofollow(dir)?;
    set_mode(dir, 0o700)?;
    apply_os_exclusions(dir, is_root);
    Ok(())
}

fn write_mirror_file_atomic(
    base: &Path,
    target: &Path,
    bytes: &[u8],
    read_only: bool,
) -> Result<(), String> {
    let parent = target
        .parent()
        .ok_or_else(|| format!("mirror file missing parent: {}", target.display()))?;
    ensure_dir_no_symlinks(base, parent)?;
    verify_dir_nofollow(parent)?;
    ensure_not_symlink(target)?;

    #[cfg(windows)]
    if let Ok(meta) = fs::symlink_metadata(target) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            perms.set_readonly(false);
            let _ = fs::set_permissions(target, perms);
        }
    }

    write_atomic(target, bytes, true)
        .map_err(|e| format!("failed to write mirror file {}: {e}", target.display()))?;

    if read_only {
        #[cfg(unix)]
        set_mode(target, 0o400)?;
        #[cfg(windows)]
        if let Ok(meta) = fs::symlink_metadata(target) {
            let mut perms = meta.permissions();
            perms.set_readonly(true);
            let _ = fs::set_permissions(target, perms);
        }
    }
    Ok(())
}

fn slugify_filename(raw: &str, fallback: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 64 {
            break;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn short8(id: &str) -> String {
    let stripped = id
        .strip_prefix("src-")
        .or_else(|| id.strip_prefix("card-"))
        .unwrap_or(id);
    let clean: String = stripped
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect();
    if clean.len() >= 4 {
        clean.to_ascii_lowercase()
    } else {
        let digest = blake3::hash(id.as_bytes());
        let prefix = digest.as_bytes().get(..4).unwrap_or(digest.as_bytes());
        hex::encode(prefix)
    }
}

fn sanitize_single_line(raw: &str, redactor: Option<&Redactor>, max_chars: usize) -> String {
    let stripped = strip_prompt_smuggling_unicode(raw);
    let scrubbed = match redactor {
        Some(r) => r.text(&stripped).into_owned(),
        None => stripped,
    };
    let mut cleaned = String::with_capacity(scrubbed.len().min(max_chars));
    let mut last_space = true;
    for ch in scrubbed.chars() {
        let mapped = match ch {
            '\r' | '\n' | '\t' | '|' => ' ',
            '<' | '>' => ' ',
            c if c.is_control() => continue,
            c => c,
        };
        if mapped.is_whitespace() {
            if !last_space {
                cleaned.push(' ');
                last_space = true;
            }
        } else {
            cleaned.push(mapped);
            last_space = false;
        }
        if cleaned.chars().count() >= max_chars {
            break;
        }
    }
    cleaned.trim().to_owned()
}

fn sanitize_prose(raw: &str, redactor: Option<&Redactor>) -> String {
    let stripped = strip_prompt_smuggling_unicode(raw);
    match redactor {
        Some(r) => r.text(&stripped).into_owned(),
        None => stripped,
    }
}

fn format_date_ymd(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    match OffsetDateTime::from_unix_timestamp(secs) {
        Ok(dt) => {
            let d: Date = dt.date();
            format!("{:04}-{:02}-{:02}", d.year(), u8::from(d.month()), d.day())
        }
        Err(_) => "1970-01-01".to_owned(),
    }
}

fn yaml_quote(raw: &str) -> String {
    let escaped = raw
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace(['\n', '\r'], " ");
    format!("\"{escaped}\"")
}

fn canonical_card_id(card_id: &str) -> String {
    if card_id.starts_with("card-") {
        card_id.to_owned()
    } else {
        format!("card-{card_id}")
    }
}

fn is_org_scope(store_key: &str, org_id: Option<&str>) -> bool {
    org_id.is_some() || store_key.starts_with("org:")
}

/// Restricted non-wide org stores (such as Stripe `org:<org>:billing`) MUST NEVER be mirrored
/// into general agent `$SIKEMUX_RESEARCH_DIR` workspaces.
pub(crate) fn is_restricted_billing_store_key(store_key: &str) -> bool {
    store_key.starts_with("org:") && store_key.ends_with(":billing")
}

/// Returns true if `resource_id` carries a `research_acls` entry that restricts access below the
/// general org-wide visibility of an `org:` store (e.g., billing-only or subset-principal ACL).
pub(crate) fn is_restricted_for_general_org_surface(
    conn: &Connection,
    resource_kind: &str,
    resource_id: &str,
    store_key: &str,
    org_id: Option<&str>,
) -> bool {
    if is_restricted_billing_store_key(store_key) {
        return true;
    }
    let Some(acl) =
        crate::server::saas_ingest::store::load_resource_acl_conn(conn, resource_kind, resource_id)
            .ok()
            .flatten()
    else {
        return false;
    };
    if store_key.starts_with("org:") {
        let Some(org) = org_id.or_else(|| {
            store_key
                .strip_prefix("org:")
                .and_then(|rest| rest.split(':').next())
        }) else {
            return true;
        };
        let canon = crate::server::space::taint::canonical_org_key(org);
        let wide_principal = format!("org:{canon}");
        return !acl.policy.principals.contains(&wide_principal);
    }
    false
}

fn load_active_topic_cards(conn: &Connection, store_key: &str) -> Result<Vec<TopicCard>, String> {
    if is_restricted_billing_store_key(store_key) {
        return Ok(Vec::new());
    }
    let mut stmt = conn
        .prepare(
            "SELECT body FROM entries
             WHERE key = ?1 AND kind = ?2 AND deleted_at_ms IS NULL
             ORDER BY updated_at_ms DESC, id DESC",
        )
        .map_err(|e| format!("failed to prepare mirror topic query: {e}"))?;
    let rows = stmt
        .query_map(params![store_key, TOPIC_CARD_KIND], |row| {
            row.get::<_, String>(0)
        })
        .map_err(|e| format!("failed to query mirror topics: {e}"))?;
    let mut cards = Vec::new();
    for row in rows {
        let body = row.map_err(|e| format!("failed to read mirror topic row: {e}"))?;
        if let Ok(card) = sikemux_base::json::from_str::<TopicCard>(&body) {
            if card.deleted_at_ms.is_none()
                && !is_restricted_for_general_org_surface(
                    conn,
                    "topic_card",
                    &card.card_id,
                    store_key,
                    card.org_id.as_deref(),
                )
            {
                cards.push(card);
            }
        }
    }
    sikemux_base::sort::by(&mut cards, |a, b| {
        b.updated_at_ms
            .cmp(&a.updated_at_ms)
            .then_with(|| a.topic_key.cmp(&b.topic_key))
            .then_with(|| a.card_id.cmp(&b.card_id))
    });
    Ok(cards)
}

fn allocate_topic_filenames(cards: &[TopicCard]) -> Vec<(String, &TopicCard)> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::with_capacity(cards.len());
    for card in cards {
        let base = slugify_filename(&card.topic_key, &short8(&card.card_id));
        let filename = if seen.insert(base.clone()) {
            format!("{base}.md")
        } else {
            let disambiguated = format!("{base}--{}", short8(&card.card_id));
            seen.insert(disambiguated.clone());
            format!("{disambiguated}.md")
        };
        out.push((filename, card));
    }
    out
}

fn render_index_md(topics: &[(String, &TopicCard)], redactor: Option<&Redactor>) -> String {
    let mut lines: Vec<String> = vec![
        "# Research Index".to_owned(),
        String::new(),
        "Read-only disposable mirror. Search with `rg`; inspect `topics/` and `sources/trusted/`; mutate via `research_save`."
            .to_owned(),
        String::new(),
    ];

    if topics.is_empty() {
        lines.push("_No topic cards yet in this scope._".to_owned());
    } else {
        let shown = topics.len().min(MAX_INDEX_TOPICS);
        for (filename, card) in topics.iter().take(shown) {
            let triggers: Vec<String> = card
                .plain_triggers
                .iter()
                .take(4)
                .map(|t| sanitize_single_line(t, redactor, 32))
                .filter(|t| !t.is_empty())
                .collect();
            let trigger_str = if triggers.is_empty() {
                sanitize_single_line(&card.title, redactor, 48)
            } else {
                triggers.join(", ")
            };
            let active_claims = card
                .claims
                .iter()
                .filter(|c| c.status == ClaimStatus::Active)
                .count();
            lines.push(format!(
                "topics/{filename} | {}@v{} | triggers: {trigger_str} | updated: {} | {active_claims} claims",
                canonical_card_id(&card.card_id),
                card.version,
                format_date_ymd(card.updated_at_ms),
            ));
        }
        let omitted = topics.len().saturating_sub(shown);
        if omitted > 0 {
            lines.push(format!("+{omitted} older topics in topics/; use rg"));
        }
    }

    if lines.len() > MAX_INDEX_LINES {
        lines.truncate(MAX_INDEX_LINES);
    }
    let mut rendered = lines.join("\n");
    rendered.push('\n');
    rendered
}

fn render_sources_md(sources: &[SourceSummary], redactor: Option<&Redactor>) -> String {
    let mut lines = Vec::with_capacity(sources.len() + 4);
    lines.push("# Sources Catalog".to_owned());
    lines.push(String::new());
    lines.push(
        "Metadata index only. Trusted bodies live in `sources/trusted/`; `external_untrusted` bodies stay inside `research_read_source`."
            .to_owned(),
    );
    lines.push(String::new());

    if sources.is_empty() {
        lines.push("_No ingested sources yet in this scope._".to_owned());
    } else {
        for src in sources {
            let title = sanitize_single_line(&src.title, redactor, 120);
            let title = if title.is_empty() {
                "untitled".to_owned()
            } else {
                title
            };
            let kind = sanitize_single_line(&src.kind, None, 32);
            lines.push(format!(
                "{} | {} | trust: {} | {}",
                src.source_id,
                kind,
                src.trust_class.as_str(),
                title,
            ));
        }
    }

    let mut rendered = lines.join("\n");
    rendered.push('\n');
    rendered
}

fn render_topic_card_md(card: &TopicCard, redactor: Option<&Redactor>) -> String {
    let mut out = String::new();
    let scope_label = if card.org_id.is_some() || card.store_key.starts_with("org:") {
        "org"
    } else if card.store_key == PERSONAL {
        "personal"
    } else {
        "project"
    };
    let triggers: Vec<String> = card
        .plain_triggers
        .iter()
        .map(|t| yaml_quote(&sanitize_single_line(t, redactor, 80)))
        .collect();
    let sources: Vec<String> = card
        .source_refs
        .iter()
        .map(|s| yaml_quote(&sanitize_single_line(s, None, 120)))
        .collect();

    out.push_str("---\n");
    out.push_str(&format!(
        "id: {}\n",
        yaml_quote(&canonical_card_id(&card.card_id))
    ));
    out.push_str(&format!("version: {}\n", card.version));
    out.push_str(&format!("scope: {}\n", yaml_quote(scope_label)));
    out.push_str(&format!(
        "updated: {}\n",
        yaml_quote(&format_date_ymd(card.updated_at_ms))
    ));
    out.push_str(&format!("triggers: [{}]\n", triggers.join(", ")));
    out.push_str(&format!("sources: [{}]\n", sources.join(", ")));
    out.push_str("---\n\n");

    let title = sanitize_single_line(&card.title, redactor, 160);
    out.push_str(&format!("# {title}\n\n"));

    out.push_str("## Claims\n\n");
    let active_claims: Vec<_> = card
        .claims
        .iter()
        .filter(|c| c.status == ClaimStatus::Active)
        .collect();
    if active_claims.is_empty() {
        out.push_str("_None._\n\n");
    } else {
        for claim in active_claims {
            let text = sanitize_prose(&claim.text, redactor);
            let text_line = text.trim().replace('\n', " ");
            if claim.evidence.is_empty() {
                out.push_str(&format!("- {text_line}\n"));
            } else {
                let ev: Vec<String> = claim
                    .evidence
                    .iter()
                    .map(|e| sanitize_single_line(e, None, 96))
                    .filter(|e| !e.is_empty())
                    .collect();
                out.push_str(&format!("- {text_line} [{}]\n", ev.join(", ")));
            }
        }
        out.push('\n');
    }

    out.push_str("## Constraints\n\n");
    if card.constraints.is_empty() {
        out.push_str("_None._\n\n");
    } else {
        for constraint in &card.constraints {
            let text = sanitize_prose(constraint, redactor);
            out.push_str(&format!("- {}\n", text.trim().replace('\n', " ")));
        }
        out.push('\n');
    }

    out.push_str("## Dead Ends\n\n");
    if card.rejected_dead_ends.is_empty() {
        out.push_str("_None._\n");
    } else {
        for dead in &card.rejected_dead_ends {
            let approach = sanitize_single_line(&dead.approach, redactor, 160);
            let reason = sanitize_prose(&dead.reason, redactor)
                .trim()
                .replace('\n', " ");
            if dead.evidence.is_empty() {
                out.push_str(&format!("- **{approach}**: {reason}\n"));
            } else {
                let ev: Vec<String> = dead
                    .evidence
                    .iter()
                    .map(|e| sanitize_single_line(e, None, 96))
                    .filter(|e| !e.is_empty())
                    .collect();
                out.push_str(&format!("- **{approach}**: {reason} [{}]\n", ev.join(", ")));
            }
        }
    }

    out
}

fn render_trusted_source_md(
    summary: &SourceSummary,
    raw_text: &str,
    redactor: Option<&Redactor>,
) -> String {
    let mut out = String::new();
    let title = sanitize_single_line(&summary.title, redactor, 160);
    let kind = sanitize_single_line(&summary.kind, None, 32);
    out.push_str("---\n");
    out.push_str(&format!("id: {}\n", yaml_quote(&summary.source_id)));
    out.push_str(&format!("kind: {}\n", yaml_quote(&kind)));
    out.push_str(&format!(
        "trust: {}\n",
        yaml_quote(summary.trust_class.as_str())
    ));
    out.push_str(&format!(
        "ingested: {}\n",
        yaml_quote(&format_date_ymd(summary.ingested_at))
    ));
    out.push_str("---\n\n");
    out.push_str(&format!("# {title}\n\n"));
    let body = sanitize_prose(raw_text, redactor);
    out.push_str(body.trim_end());
    out.push('\n');
    out
}

fn prune_stale_md_files(dir: &Path, expected: &HashSet<String>) -> Result<(), String> {
    verify_dir_nofollow(dir)?;
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(format!("failed to read {}: {err}", dir.display())),
    };
    for entry in entries {
        let Ok(entry) = entry else { continue };
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.ends_with(".md") || expected.contains(name_str) {
            continue;
        }
        let path = entry.path();
        ensure_not_symlink(&path)?;
        #[cfg(windows)]
        if let Ok(meta) = fs::symlink_metadata(&path) {
            let mut perms = meta.permissions();
            if perms.readonly() {
                perms.set_readonly(false);
                let _ = fs::set_permissions(&path, perms);
            }
        }
        let _ = fs::remove_file(&path);
    }
    Ok(())
}

fn scope_is_summary_only(
    core: Option<&Core>,
    store: &crate::server::space::summary_egress::SummaryEgressRegistry,
    store_key: &str,
    org_id: Option<&str>,
    project_hint: Option<&str>,
) -> bool {
    if store.fail_closed_reason().is_some() {
        return true;
    }
    if !store.has_any_summary_only() {
        return false;
    }
    let mut keys = vec![store_key.to_owned()];
    let mut push_project_keys = |proj: &str| {
        let trimmed = proj.trim();
        if trimmed.is_empty()
            || trimmed == PERSONAL
            || trimmed.starts_with("org:")
            || trimmed.starts_with("repo:")
            || trimmed.starts_with("space:")
        {
            return;
        }
        if !keys.iter().any(|k| k == trimmed) {
            keys.push(trimmed.to_owned());
        }
        if let Some(core) = core {
            let repo_key = crate::server::space::repo_key_for_project(core, trimmed);
            if !repo_key.is_empty() && !keys.iter().any(|k| k == &repo_key) {
                keys.push(repo_key);
            }
        } else {
            if let Some(remote_id) = crate::git::is_git_repo(Path::new(trimmed))
                .then(|| crate::git::remote::project_identity(trimmed))
                .flatten()
            {
                let rk = crate::server::shares::key(&remote_id);
                if !keys.iter().any(|k| k == &rk) {
                    keys.push(rk);
                }
            }
            let path_key = crate::server::shares::key(trimmed);
            if !keys.iter().any(|k| k == &path_key) {
                keys.push(path_key);
            }
        }
    };
    push_project_keys(store_key);
    if let Some(proj) = project_hint {
        push_project_keys(proj);
    }
    if let Some(org) = org_id {
        let canonical = crate::server::space::taint::canonical_org_key(org);
        if !canonical.is_empty() {
            keys.push(format!("org:{canonical}"));
            keys.push(org.to_owned());
        }
    }
    if let Some(org_from_key) = org_id_from_store_key(store_key) {
        let canonical = crate::server::space::taint::canonical_org_key(&org_from_key);
        if !canonical.is_empty() {
            keys.push(format!("org:{canonical}"));
        }
    }
    store.effective_for_scopes(&keys).is_some()
}

/// Synchronizes one `(server_id, store_key, org_id)` scope into `<cache_base>/mirrors*/<server_hash>/<scope_hash>/`.
/// Returns the materialized absolute scope directory path.
#[cfg(test)]
pub(crate) fn sync_scope_in(
    conn: &Connection,
    cache_base: &Path,
    server_id: &str,
    store_key: &str,
    org_id: Option<&str>,
) -> Result<PathBuf, String> {
    sync_scope_in_with_egress(conn, cache_base, server_id, store_key, org_id, false)
}

/// Synchronizes one scope with explicit `summary_only` egress enforcement: when `summary_only`
/// is true, raw source bodies are NEVER materialized into `sources/trusted/*.md` and any stale
/// files there are pruned.
pub(crate) fn sync_scope_in_with_egress(
    conn: &Connection,
    cache_base: &Path,
    server_id: &str,
    store_key: &str,
    org_id: Option<&str>,
    summary_only: bool,
) -> Result<PathBuf, String> {
    if is_restricted_billing_store_key(store_key) {
        return Err(format!(
            "refusing to mirror restricted billing store `{store_key}` into agent workspace"
        ));
    }
    let salt = load_or_create_host_salt(conn)?;
    let root = mirrors_root_in(cache_base);
    let server_dir = server_dir_in(cache_base, &salt, server_id);
    let scope_dir = scope_dir_in(cache_base, &salt, server_id, store_key);
    let topics_dir = scope_dir.join("topics");
    let sources_dir = scope_dir.join("sources");
    let trusted_dir = sources_dir.join("trusted");

    ensure_secure_dir(&root, &root, true)?;
    ensure_secure_dir(&root, &server_dir, false)?;
    ensure_secure_dir(&root, &scope_dir, false)?;
    ensure_secure_dir(&root, &topics_dir, false)?;
    ensure_secure_dir(&root, &sources_dir, false)?;
    // Re-open `sources/trusted/` writable (`0700`) during sync, then lock back to `0500` below.
    ensure_secure_dir(&root, &trusted_dir, false)?;

    let redactor =
        is_org_scope(store_key, org_id).then(|| Redactor::new(Scope::SharedOrg, None, Vec::new()));

    let cards = load_active_topic_cards(conn, store_key)?;
    let allocated_topics = allocate_topic_filenames(&cards);

    let sources: Vec<SourceSummary> =
        list_sources_conn(conn, store_key, org_id, None, false, MAX_SOURCES_CATALOG)?
            .into_iter()
            .filter(|src| {
                !is_restricted_for_general_org_surface(
                    conn,
                    "source",
                    &src.source_id,
                    store_key,
                    src.org_id.as_deref(),
                )
            })
            .collect();

    let index_md = render_index_md(&allocated_topics, redactor.as_ref());
    write_mirror_file_atomic(
        &root,
        &scope_dir.join("INDEX.md"),
        index_md.as_bytes(),
        true,
    )?;

    let sources_md = render_sources_md(&sources, redactor.as_ref());
    write_mirror_file_atomic(
        &root,
        &scope_dir.join("SOURCES.md"),
        sources_md.as_bytes(),
        true,
    )?;

    let mut expected_topics = HashSet::with_capacity(allocated_topics.len());
    for (filename, card) in &allocated_topics {
        let content = render_topic_card_md(card, redactor.as_ref());
        write_mirror_file_atomic(&root, &topics_dir.join(filename), content.as_bytes(), true)?;
        expected_topics.insert(filename.clone());
    }
    prune_stale_md_files(&topics_dir, &expected_topics)?;

    let mut expected_trusted = HashSet::new();
    if !summary_only {
        for summary in &sources {
            // Security invariant: NEVER materialize `external_untrusted` raw source bodies on disk.
            if !matches!(
                summary.trust_class,
                TrustClass::InternalAuthored | TrustClass::HumanCurated
            ) {
                continue;
            }
            let Some(record) = get_source_conn(conn, &summary.source_id, org_id)? else {
                continue;
            };
            if record.raw_text.is_empty() && summary.raw_bytes > 0 {
                continue;
            }
            let filename = format!(
                "{}--{}.md",
                slugify_filename(&summary.title, "source"),
                short8(&summary.source_id),
            );
            let content = render_trusted_source_md(summary, &record.raw_text, redactor.as_ref());
            write_mirror_file_atomic(
                &root,
                &trusted_dir.join(&filename),
                content.as_bytes(),
                true,
            )?;
            expected_trusted.insert(filename);
        }
    }
    prune_stale_md_files(&trusted_dir, &expected_trusted)?;
    // Lock `sources/trusted/` directory to `0500` at rest.
    set_mode(&trusted_dir, 0o500)?;

    Ok(scope_dir)
}

/// Fast incremental mirror refresh for a single Topic Card save: atomically rewrites only
/// the touched `topics/<slug>.md` (or prunes if retired) and `INDEX.md`, skipping trusted-source
/// re-materialization so `research_save` refreshes the mirror in `<0.5 ms`.
/// Returns `(scope_dir, Some(topic_file_path))` for active cards or `(scope_dir, None)` if retired.
pub(crate) fn sync_topic_card_in(
    conn: &Connection,
    cache_base: &Path,
    server_id: &str,
    store_key: &str,
    org_id: Option<&str>,
    card_id: &str,
) -> Result<(PathBuf, Option<PathBuf>), String> {
    if is_restricted_billing_store_key(store_key) {
        return Err(format!(
            "refusing to mirror restricted billing store `{store_key}` into agent workspace"
        ));
    }
    let salt = load_or_create_host_salt(conn)?;
    let root = mirrors_root_in(cache_base);
    let server_dir = server_dir_in(cache_base, &salt, server_id);
    let scope_dir = scope_dir_in(cache_base, &salt, server_id, store_key);
    let topics_dir = scope_dir.join("topics");
    let sources_dir = scope_dir.join("sources");
    let trusted_dir = sources_dir.join("trusted");

    ensure_secure_dir(&root, &root, true)?;
    ensure_secure_dir(&root, &server_dir, false)?;
    ensure_secure_dir(&root, &scope_dir, false)?;
    ensure_secure_dir(&root, &topics_dir, false)?;
    if !trusted_dir.exists() {
        ensure_secure_dir(&root, &sources_dir, false)?;
        ensure_secure_dir(&root, &trusted_dir, false)?;
        set_mode(&trusted_dir, 0o500)?;
    }

    let redactor =
        is_org_scope(store_key, org_id).then(|| Redactor::new(Scope::SharedOrg, None, Vec::new()));

    let cards = load_active_topic_cards(conn, store_key)?;
    let allocated_topics = allocate_topic_filenames(&cards);

    let index_md = render_index_md(&allocated_topics, redactor.as_ref());
    write_mirror_file_atomic(
        &root,
        &scope_dir.join("INDEX.md"),
        index_md.as_bytes(),
        true,
    )?;

    if !scope_dir.join("SOURCES.md").exists() {
        let sources: Vec<SourceSummary> =
            list_sources_conn(conn, store_key, org_id, None, false, MAX_SOURCES_CATALOG)?
                .into_iter()
                .filter(|src| {
                    !is_restricted_for_general_org_surface(
                        conn,
                        "source",
                        &src.source_id,
                        store_key,
                        src.org_id.as_deref(),
                    )
                })
                .collect();
        let sources_md = render_sources_md(&sources, redactor.as_ref());
        write_mirror_file_atomic(
            &root,
            &scope_dir.join("SOURCES.md"),
            sources_md.as_bytes(),
            true,
        )?;
    }

    let mut target_path = None;
    let mut expected_topics = HashSet::with_capacity(allocated_topics.len());
    for (filename, card) in &allocated_topics {
        let file_path = topics_dir.join(filename);
        if card.card_id == card_id || !file_path.exists() {
            let content = render_topic_card_md(card, redactor.as_ref());
            write_mirror_file_atomic(&root, &file_path, content.as_bytes(), true)?;
        }
        if card.card_id == card_id {
            target_path = Some(file_path);
        }
        expected_topics.insert(filename.clone());
    }
    prune_stale_md_files(&topics_dir, &expected_topics)?;

    Ok((scope_dir, target_path))
}

/// Incrementally refreshes one Topic Card + `INDEX.md` for `core` and returns the materialized
/// topic file path (or scope directory if the card was retired).
pub(crate) fn sync_topic_card_for_core(
    core: &Core,
    store_key: &str,
    org_id: Option<&str>,
    card_id: &str,
) -> Option<PathBuf> {
    if is_restricted_billing_store_key(store_key) {
        return None;
    }
    let server_id = server_id_for_scope(core, org_id);
    let cache_base = sikemux_process::paths::cache_dir()
        .unwrap_or_else(|| std::env::temp_dir().join("sikemux-cache"));
    let db = core.memory().db.locked();
    match sync_topic_card_in(
        db.connection(),
        &cache_base,
        &server_id,
        store_key,
        org_id,
        card_id,
    ) {
        Ok((scope_dir, topic_path)) => Some(topic_path.unwrap_or(scope_dir)),
        Err(err) => {
            eprintln!("sikemux mirror: failed to sync topic card {card_id} in {store_key}: {err}");
            None
        }
    }
}

/// Synchronizes one scope for `core` using the OS cache mirror root.
pub(crate) fn sync_scope_for_core(
    core: &Core,
    store_key: &str,
    org_id: Option<&str>,
) -> Option<PathBuf> {
    if is_restricted_billing_store_key(store_key) {
        return None;
    }
    let server_id = server_id_for_scope(core, org_id);
    let cache_base = sikemux_process::paths::cache_dir()
        .unwrap_or_else(|| std::env::temp_dir().join("sikemux-cache"));
    let summary_only = scope_is_summary_only(
        Some(core),
        core.space().summary_egress(),
        store_key,
        org_id,
        None,
    );
    let db = core.memory().db.locked();
    match sync_scope_in_with_egress(
        db.connection(),
        &cache_base,
        &server_id,
        store_key,
        org_id,
        summary_only,
    ) {
        Ok(path) => Some(path),
        Err(err) => {
            eprintln!("sikemux mirror: failed to sync scope {store_key}: {err}");
            None
        }
    }
}

/// Whether any permitted scope for `project` currently holds at least one active topic card or source.
pub(crate) fn project_has_research(core: &Core, project: &str) -> bool {
    let scopes = resolve_project_source_scopes(core, project);
    if scopes.is_empty() {
        return false;
    }
    let db = core.memory().db.locked();
    let conn = db.connection();
    for (store_key, _) in scopes {
        let has_topic: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM entries WHERE key = ?1 AND kind = ?2 AND deleted_at_ms IS NULL)",
                params![store_key, TOPIC_CARD_KIND],
                |row| row.get(0),
            )
            .unwrap_or(false);
        if has_topic {
            return true;
        }
        let has_source: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sources WHERE store_key = ?1 AND archived_at IS NULL)",
                params![store_key],
                |row| row.get(0),
            )
            .unwrap_or(false);
        if has_source {
            return true;
        }
    }
    false
}

/// Computes the deterministic absolute mirror directories permitted for `project` WITHOUT writing
/// files (safe to call from prompt/brief builders for byte-stable Turn-1 pointers).
pub(crate) fn permitted_scope_dirs_for_project(core: &Core, project: &str) -> Vec<PathBuf> {
    let scopes = resolve_project_source_scopes(core, project);
    if scopes.is_empty() {
        return Vec::new();
    }
    let cache_base = sikemux_process::paths::cache_dir()
        .unwrap_or_else(|| std::env::temp_dir().join("sikemux-cache"));
    let salt = {
        let db = core.memory().db.locked();
        match load_or_create_host_salt(db.connection()) {
            Ok(salt) => salt,
            Err(_) => return Vec::new(),
        }
    };
    let mut dirs = Vec::with_capacity(scopes.len());
    for (store_key, org_id) in scopes {
        let server_id = server_id_for_scope(core, org_id.as_deref());
        let dir = scope_dir_in(&cache_base, &salt, &server_id, &store_key);
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

/// Ensures every permitted scope mirror for `project` is materialized on disk and returns their
/// absolute paths in deterministic order for sandbox `extra_readable_roots` and `--add-dir`.
pub(crate) fn ensure_permitted_scope_dirs_for_project(core: &Core, project: &str) -> Vec<PathBuf> {
    let scopes = resolve_project_source_scopes(core, project);
    if scopes.is_empty() {
        return Vec::new();
    }
    let cache_base = sikemux_process::paths::cache_dir()
        .unwrap_or_else(|| std::env::temp_dir().join("sikemux-cache"));
    let mut dirs = Vec::with_capacity(scopes.len());
    let db = core.memory().db.locked();
    for (store_key, org_id) in scopes {
        let server_id = server_id_for_scope(core, org_id.as_deref());
        let summary_only = scope_is_summary_only(
            Some(core),
            core.space().summary_egress(),
            &store_key,
            org_id.as_deref(),
            Some(project),
        );
        match sync_scope_in_with_egress(
            db.connection(),
            &cache_base,
            &server_id,
            &store_key,
            org_id.as_deref(),
            summary_only,
        ) {
            Ok(dir) => {
                if !dirs.contains(&dir) {
                    dirs.push(dir);
                }
            }
            Err(err) => {
                eprintln!("sikemux mirror: failed to ensure scope {store_key}: {err}");
            }
        }
    }
    dirs
}

pub(crate) fn discover_scopes_in_db(conn: &Connection) -> BTreeMap<String, Option<String>> {
    let mut scopes: BTreeMap<String, Option<String>> = BTreeMap::new();
    scopes.insert(PERSONAL.to_owned(), None);

    if let Ok(mut stmt) =
        conn.prepare("SELECT DISTINCT key FROM entries WHERE kind = ?1 AND deleted_at_ms IS NULL")
    {
        if let Ok(rows) = stmt.query_map(params![TOPIC_CARD_KIND], |row| row.get::<_, String>(0)) {
            for key in rows.flatten() {
                if key == MIRROR_HOST_SALT_KEY || is_restricted_billing_store_key(&key) {
                    continue;
                }
                let org = org_id_from_store_key(&key);
                scopes.entry(key).or_insert(org);
            }
        }
    }

    if let Ok(mut stmt) =
        conn.prepare("SELECT DISTINCT store_key, org_id FROM sources WHERE archived_at IS NULL")
    {
        if let Ok(rows) = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        }) {
            for (store_key, org_id) in rows.flatten() {
                if store_key == MIRROR_HOST_SALT_KEY || is_restricted_billing_store_key(&store_key)
                {
                    continue;
                }
                scopes.insert(store_key, org_id);
            }
        }
    }

    scopes
}

fn org_id_from_store_key(store_key: &str) -> Option<String> {
    let rest = store_key.strip_prefix("org:")?;
    let org = rest.split(':').next().unwrap_or(rest).trim();
    (!org.is_empty()).then(|| org.to_owned())
}

/// Synchronizes only the specified dirty `(store_key, org_id)` scopes directly from
/// `<data_dir>/memory.sqlite3` into `cache_base`.
pub(crate) fn sync_dirty_scopes_from_db_in(
    data_dir: &Path,
    cache_base: &Path,
    server_id: &str,
    dirty_scopes: &[(String, Option<String>)],
) -> Vec<PathBuf> {
    if dirty_scopes.is_empty() {
        return Vec::new();
    }
    let db_path = data_dir.join("memory.sqlite3");
    if !db_path.exists() {
        return Vec::new();
    }
    let Ok(conn) = Connection::open(&db_path) else {
        return Vec::new();
    };
    let _ = conn.busy_timeout(std::time::Duration::from_secs(5));
    let egress_store =
        crate::server::space::summary_egress::SummaryEgressRegistry::new(Some(data_dir));
    let mut seen = BTreeSet::new();
    let mut synced = Vec::new();
    for (store_key, org_id) in dirty_scopes {
        if store_key == MIRROR_HOST_SALT_KEY || !seen.insert((store_key.clone(), org_id.clone())) {
            continue;
        }
        let summary_only =
            scope_is_summary_only(None, &egress_store, store_key, org_id.as_deref(), None);
        if let Ok(path) = sync_scope_in_with_egress(
            &conn,
            cache_base,
            server_id,
            store_key,
            org_id.as_deref(),
            summary_only,
        ) {
            synced.push(path);
        }
    }
    synced
}

/// Synchronizes only the specified dirty `(store_key, org_id)` scopes using `core`'s active
/// `memory.sqlite3` and server routing.
pub(crate) fn sync_dirty_scopes_for_core(
    core: &Core,
    dirty_scopes: &[(String, Option<String>)],
) -> Vec<PathBuf> {
    if dirty_scopes.is_empty() {
        return Vec::new();
    }
    let cache_base = sikemux_process::paths::cache_dir()
        .unwrap_or_else(|| std::env::temp_dir().join("sikemux-cache"));
    let db = core.memory().db.locked();
    let mut seen = BTreeSet::new();
    let mut synced = Vec::new();
    for (store_key, org_id) in dirty_scopes {
        if store_key == MIRROR_HOST_SALT_KEY || !seen.insert((store_key.clone(), org_id.clone())) {
            continue;
        }
        let server_id = server_id_for_scope(core, org_id.as_deref());
        let summary_only = scope_is_summary_only(
            Some(core),
            core.space().summary_egress(),
            store_key,
            org_id.as_deref(),
            None,
        );
        if let Ok(path) = sync_scope_in_with_egress(
            db.connection(),
            &cache_base,
            &server_id,
            store_key,
            org_id.as_deref(),
            summary_only,
        ) {
            synced.push(path);
        }
    }
    synced
}

/// Cold-start / post-hydrate mirror catch-up directly from `<data_dir>/memory.sqlite3` into
/// `cache_base`.
pub(crate) fn sync_all_scopes_from_db_in(
    data_dir: &Path,
    cache_base: &Path,
    server_id: &str,
) -> Vec<PathBuf> {
    let db_path = data_dir.join("memory.sqlite3");
    if !db_path.exists() {
        return Vec::new();
    }
    let Ok(conn) = Connection::open(&db_path) else {
        return Vec::new();
    };
    let _ = conn.busy_timeout(std::time::Duration::from_secs(5));
    let egress_store =
        crate::server::space::summary_egress::SummaryEgressRegistry::new(Some(data_dir));
    let scopes = discover_scopes_in_db(&conn);
    let mut synced = Vec::new();
    for (store_key, org_id) in scopes {
        let summary_only =
            scope_is_summary_only(None, &egress_store, &store_key, org_id.as_deref(), None);
        if let Ok(path) = sync_scope_in_with_egress(
            &conn,
            cache_base,
            server_id,
            &store_key,
            org_id.as_deref(),
            summary_only,
        ) {
            synced.push(path);
        }
    }
    synced
}

/// Cold-start catch-up using `core`'s active `memory.sqlite3` and server routing.
pub(crate) fn sync_all_scopes_for_core(core: &Core) {
    let cache_base = sikemux_process::paths::cache_dir()
        .unwrap_or_else(|| std::env::temp_dir().join("sikemux-cache"));
    let db = core.memory().db.locked();
    let scopes = discover_scopes_in_db(db.connection());
    for (store_key, org_id) in scopes {
        let server_id = server_id_for_scope(core, org_id.as_deref());
        let summary_only = scope_is_summary_only(
            Some(core),
            core.space().summary_egress(),
            &store_key,
            org_id.as_deref(),
            None,
        );
        let _ = sync_scope_in_with_egress(
            db.connection(),
            &cache_base,
            &server_id,
            &store_key,
            org_id.as_deref(),
            summary_only,
        );
    }
}

/// Recursively makes a tombstoned mirror directory writable (to handle `0500` dirs / `0400` files)
/// without following symlinks, then deletes it completely.
fn remove_tombstone_tree(path: &Path) {
    make_tree_removable(path);
    let _ = fs::remove_dir_all(path);
}

fn make_tree_removable(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() {
        return;
    }
    if meta.is_dir() {
        let _ = set_mode(path, 0o700);
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                make_tree_removable(&entry.path());
            }
        }
    } else {
        #[cfg(unix)]
        let _ = set_mode(path, 0o600);
        #[cfg(windows)]
        {
            let mut perms = meta.permissions();
            if perms.readonly() {
                perms.set_readonly(false);
                let _ = fs::set_permissions(path, perms);
            }
        }
    }
}

/// Synchronously atomically renames `target` to `<parent>/.tombstone-<uuid>` so the path vanishes
/// immediately, then spawns background cleanup of the tombstone directory.
fn wipe_dir_atomic(target: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(target) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        let _ = fs::remove_file(target);
        return true;
    }
    let Some(parent) = target.parent() else {
        return false;
    };
    let tombstone = parent.join(format!("{TOMBSTONE_PREFIX}{}", Uuid::new_v4()));
    if fs::rename(target, &tombstone).is_err() {
        // Fallback if atomic rename fails (e.g., locked permissions on parent).
        remove_tombstone_tree(target);
        return true;
    }
    let cleanup_path = tombstone.clone();
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn_blocking(move || remove_tombstone_tree(&cleanup_path));
    } else {
        std::thread::spawn(move || remove_tombstone_tree(&cleanup_path));
    }
    true
}

/// Atomically wipes all mirrored scopes for `server_id` under `cache_base`.
pub(crate) fn wipe_server_in(conn: &Connection, cache_base: &Path, server_id: &str) -> bool {
    let Ok(Some(salt)) = read_host_salt(conn) else {
        return false;
    };
    let target = server_dir_in(cache_base, &salt, server_id);
    wipe_dir_atomic(&target)
}

/// Atomically wipes one mirrored scope `(server_id, scope_id)` under `cache_base`.
#[cfg(test)]
pub(crate) fn wipe_scope_in(
    conn: &Connection,
    cache_base: &Path,
    server_id: &str,
    scope_id: &str,
) -> bool {
    let Ok(Some(salt)) = read_host_salt(conn) else {
        return false;
    };
    let target = scope_dir_in(cache_base, &salt, server_id, scope_id);
    wipe_dir_atomic(&target)
}

/// Atomically wipes all mirrored scopes belonging to `server_id` (sign-out / server removal).
pub(crate) fn wipe_server(core: &Core, server_id: &str) -> bool {
    let cache_base = sikemux_process::paths::cache_dir()
        .unwrap_or_else(|| std::env::temp_dir().join("sikemux-cache"));
    let db = core.memory().db.locked();
    wipe_server_in(db.connection(), &cache_base, server_id)
}

/// Atomically wipes one scope by `(server_id, scope_id)` using `core`'s active database.
pub(crate) fn wipe_scope(core: &Core, server_id: &str, scope_id: &str) -> bool {
    let cache_base = sikemux_process::paths::cache_dir()
        .unwrap_or_else(|| std::env::temp_dir().join("sikemux-cache"));
    let db = core.memory().db.locked();
    wipe_scope_matching_in(db.connection(), &cache_base, server_id, scope_id)
}

/// Atomically wipes a store key's mirror on `core` (used when an org store or project plaintext is
/// forgotten/purged).
pub(crate) fn wipe_scope_for_store(core: &Core, store_key: &str, org_id: Option<&str>) -> bool {
    let server_id = server_id_for_scope(core, org_id);
    wipe_scope(core, &server_id, store_key)
}

/// Atomically wipes all mirrored scopes matching `scope_id` directly from `<data_dir>/memory.sqlite3`
/// (called from `cloud_state::sync` on `403` / membership revocation where only `data_dir` is held).
pub(crate) fn wipe_scope_by_data_dir_in(
    data_dir: &Path,
    cache_base: &Path,
    server_id: &str,
    scope_id: &str,
) -> bool {
    let db_path = data_dir.join("memory.sqlite3");
    let Ok(conn) = Connection::open(&db_path) else {
        return false;
    };
    let _ = conn.busy_timeout(std::time::Duration::from_secs(5));
    let effective_server = if server_id.trim().is_empty() {
        DEFAULT_SERVER_ID
    } else {
        server_id
    };
    wipe_scope_matching_in(&conn, cache_base, effective_server, scope_id)
}

/// Atomically wipes all mirrored scopes matching `scope_id` in the host's default mirror cache.
pub(crate) fn wipe_scope_by_data_dir(data_dir: &Path, server_id: &str, scope_id: &str) -> bool {
    let cache_base = sikemux_process::paths::cache_dir()
        .unwrap_or_else(|| std::env::temp_dir().join("sikemux-cache"));
    wipe_scope_by_data_dir_in(data_dir, &cache_base, server_id, scope_id)
}

fn wipe_scope_matching_in(
    conn: &Connection,
    cache_base: &Path,
    server_id: &str,
    scope_id: &str,
) -> bool {
    let Ok(Some(salt)) = read_host_salt(conn) else {
        return false;
    };
    let mut keys: BTreeSet<String> = BTreeSet::new();
    keys.insert(scope_id.to_owned());

    // Resolve cloud-state scope IDs (`org:<raw>`, `project:<raw>:<proj>`, `user:<uid>`,
    // `personal:*`) to matching store_keys strictly for `server_id`.
    // Wiping `org:<raw>` removes ONLY org-wide mirrors (`org:<canon>`, `org:<canon>:wide`) and
    // NEVER touches granted `org:<canon>:<project_hash>` project mirrors.
    let known = discover_scopes_in_db(conn);
    let cloud = crate::cloud_state::brain::is_cloud_server_id(server_id);
    if scope_id == PERSONAL || scope_id.starts_with("user:") || scope_id.starts_with("personal:") {
        keys.insert(PERSONAL.to_owned());
        for (store_key, org_id) in known {
            if org_id.is_none()
                && !store_key.starts_with("org:")
                && !crate::cloud_state::brain::is_org_project_store_key(&store_key)
            {
                keys.insert(store_key);
            }
        }
    } else if let Some(rest) = scope_id.strip_prefix("project:") {
        if let Some((org_id, org_project_id)) = rest
            .split_once(':')
            .filter(|(o, p)| !o.is_empty() && !p.is_empty())
        {
            let project_hash = crate::cloud_state::brain::org_project_key_for_server(
                org_id,
                server_id,
                org_project_id,
            );
            let raw_org = org_id
                .trim()
                .rsplit_once('/')
                .map(|(_, r)| r)
                .unwrap_or(org_id.trim());
            let canonical_org = if cloud {
                raw_org.to_owned()
            } else {
                format!("{}/{raw_org}", server_id.trim())
            };
            keys.insert(format!("org:{canonical_org}:{project_hash}"));
            for (store_key, stored_org_id) in known {
                if crate::cloud_state::brain::row_matches_cloud_scope_for_server(
                    &store_key,
                    stored_org_id.as_deref(),
                    scope_id,
                    server_id,
                ) {
                    keys.insert(store_key);
                }
            }
        }
    } else if crate::cloud_state::brain::is_org_project_store_key(scope_id) {
        // Caller passed a concrete project store key (`org:<canon>:<project_hash>`):
        // wipe only that exact project mirror.
    } else {
        let stripped = scope_id.strip_prefix("org:").unwrap_or(scope_id);
        let target_org = stripped.strip_suffix(":wide").unwrap_or(stripped).trim();
        if !target_org.is_empty() && !target_org.contains(':') {
            let raw_org = target_org
                .rsplit_once('/')
                .map(|(_, r)| r)
                .unwrap_or(target_org);
            let canonical_org = if cloud {
                raw_org.to_owned()
            } else {
                format!("{}/{raw_org}", server_id.trim())
            };
            keys.insert(format!("org:{canonical_org}"));
            keys.insert(format!("org:{canonical_org}:wide"));
            let org_wide_scope = format!("org:{target_org}");
            for (store_key, stored_org_id) in known {
                if crate::cloud_state::brain::row_matches_cloud_scope_for_server(
                    &store_key,
                    stored_org_id.as_deref(),
                    &org_wide_scope,
                    server_id,
                ) {
                    keys.insert(store_key);
                }
            }
        }
    }

    let mut wiped_any = false;
    for key in keys {
        let target = scope_dir_in(cache_base, &salt, server_id, &key);
        if wipe_dir_atomic(&target) {
            wiped_any = true;
        }
    }
    wiped_any
}

/// Startup cleanup: removes any leftover `.tombstone-*` directories from prior interrupted wipes.
pub(crate) fn reap_tombstones() -> usize {
    let cache_base = sikemux_process::paths::cache_dir()
        .unwrap_or_else(|| std::env::temp_dir().join("sikemux-cache"));
    reap_tombstones_in(&cache_base)
}

pub(crate) fn reap_tombstones_in(cache_base: &Path) -> usize {
    let root = mirrors_root_in(cache_base);
    reap_tombstones_under(&root, 0)
}

fn reap_tombstones_under(dir: &Path, depth: usize) -> usize {
    if depth > 2 {
        return 0;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut reaped = 0usize;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let path = entry.path();
        if name_str.starts_with(TOMBSTONE_PREFIX) {
            remove_tombstone_tree(&path);
            reaped += 1;
        } else if depth < 2 {
            if let Ok(meta) = fs::symlink_metadata(&path) {
                if meta.is_dir() && !meta.file_type().is_symlink() {
                    reaped += reap_tombstones_under(&path, depth + 1);
                }
            }
        }
    }
    reaped
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::memory::db::test_connection;
    use crate::server::memory::research::{save_topic_card_conn, SaveCardRequest};
    use crate::server::memory::sources::{ingest_source_conn, IngestSourceRequest};

    fn seed_topic(conn: &mut Connection, store_key: &str, org_id: Option<&str>, idx: usize) {
        let req = SaveCardRequest {
            store_key: store_key.to_owned(),
            project_key: None,
            org_id: org_id.map(str::to_owned),
            topic_key: Some(format!("topic-{idx:03}")),
            title: Some(format!("Topic Number {idx}")),
            triggers: vec![format!("trigger-{idx}"), "mirror".to_owned()],
            add_claims: vec![format!("Claim text for topic {idx} [src-abc12345@p1]")],
            add_constraints: vec![format!("Must respect invariant {idx}")],
            add_dead_ends: vec![format!(
                "**Legacy approach {idx}**: Too slow under load [src-abc12345@p2]"
            )],
            sources: vec!["src-abc12345".to_owned()],
            created_by: "test".to_owned(),
            ..Default::default()
        };
        save_topic_card_conn(conn, &req, 1_700_000_000_000 + (idx as u64) * 1000)
            .expect("seed topic");
    }

    #[test]
    fn renders_mirror_with_index_cap_trusted_isolation_and_permissions() {
        let mut conn = test_connection();
        let tmp = tempfile::tempdir().expect("tempdir");

        for i in 0..165 {
            seed_topic(&mut conn, PERSONAL, None, i);
        }

        // Ingest one external_untrusted, one internal_authored, and one human_curated source.
        ingest_source_conn(
            &mut conn,
            &IngestSourceRequest {
                store_key: PERSONAL.to_owned(),
                org_id: None,
                kind: "web_article".to_owned(),
                title: "Untrusted <script>alert(1)</script>\u{200B}\u{202E} Report".to_owned(),
                raw_text: "UNTRUSTED_SECRET_PAYLOAD_MUST_NEVER_HIT_DISK".to_owned(),
                canonical_url: Some("https://untrusted.example/report".to_owned()),
                author: None,
                published_at: None,
                trust_class: Some(TrustClass::ExternalUntrusted),
                metadata: json!({}),
                acl_fingerprint: None,
                topics: vec!["mirror".to_owned()],
                agent_id: None,
                caller_space_id: None,
                caller_org_id: None,
            },
            1_700_001_000_000,
        )
        .expect("ingest untrusted");

        ingest_source_conn(
            &mut conn,
            &IngestSourceRequest {
                store_key: PERSONAL.to_owned(),
                org_id: None,
                kind: "internal_doc".to_owned(),
                title: "Architecture Runbook".to_owned(),
                raw_text: "Trusted internal architecture notes.".to_owned(),
                canonical_url: None,
                author: None,
                published_at: None,
                trust_class: Some(TrustClass::InternalAuthored),
                metadata: json!({}),
                acl_fingerprint: None,
                topics: vec!["mirror".to_owned()],
                agent_id: None,
                caller_space_id: None,
                caller_org_id: None,
            },
            1_700_001_001_000,
        )
        .expect("ingest internal");

        ingest_source_conn(
            &mut conn,
            &IngestSourceRequest {
                store_key: PERSONAL.to_owned(),
                org_id: None,
                kind: "note".to_owned(),
                title: "Human Curated Checklist".to_owned(),
                raw_text: "Verified by human reviewer.".to_owned(),
                canonical_url: None,
                author: None,
                published_at: None,
                trust_class: Some(TrustClass::HumanCurated),
                metadata: json!({}),
                acl_fingerprint: None,
                topics: vec!["mirror".to_owned()],
                agent_id: None,
                caller_space_id: None,
                caller_org_id: None,
            },
            1_700_001_002_000,
        )
        .expect("ingest curated");

        let scope_dir =
            sync_scope_in(&conn, tmp.path(), "srv-primary", PERSONAL, None).expect("sync mirror");

        // Opaque path must not leak server id or store key.
        let path_str = scope_dir.to_string_lossy();
        assert!(!path_str.contains("srv-primary"));
        assert!(!path_str.contains(PERSONAL));

        // INDEX.md: frontmatter-free, <= 180 lines, 150 topics + "+15 older topics" footer.
        let index_text = fs::read_to_string(scope_dir.join("INDEX.md")).expect("read INDEX.md");
        assert!(!index_text.starts_with("---"));
        let line_count = index_text.lines().count();
        assert!(
            line_count <= MAX_INDEX_LINES,
            "INDEX.md had {line_count} lines"
        );
        assert!(index_text.contains("+15 older topics in topics/; use rg"));
        assert!(index_text.contains("topics/topic-164.md | card-"));

        // SOURCES.md: sanitized catalog, zero raw untrusted prose, zero smuggling chars or tags.
        let sources_text =
            fs::read_to_string(scope_dir.join("SOURCES.md")).expect("read SOURCES.md");
        assert!(sources_text.contains("trust: external_untrusted"));
        assert!(!sources_text.contains("UNTRUSTED_SECRET_PAYLOAD_MUST_NEVER_HIT_DISK"));
        assert!(!sources_text.contains("<script>"));
        assert!(!sources_text.contains('\u{200B}'));
        assert!(!sources_text.contains('\u{202E}'));

        // sources/trusted/ contains ONLY the 2 trusted sources, NEVER external_untrusted.
        let trusted_dir = scope_dir.join("sources/trusted");
        let trusted_files: Vec<PathBuf> = fs::read_dir(&trusted_dir)
            .expect("read trusted dir")
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        assert_eq!(trusted_files.len(), 2);
        for file in &trusted_files {
            let body = fs::read_to_string(file).expect("read trusted file");
            assert!(!body.contains("UNTRUSTED_SECRET_PAYLOAD_MUST_NEVER_HIT_DISK"));
        }

        // Topic file has minimal frontmatter + clean sections.
        let topic_body =
            fs::read_to_string(scope_dir.join("topics/topic-164.md")).expect("read topic-164.md");
        assert!(topic_body.starts_with("---\nid: \"card-"));
        assert!(topic_body.contains("## Claims"));
        assert!(topic_body.contains("## Constraints"));
        assert!(topic_body.contains("## Dead Ends"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let scope_mode = fs::metadata(&scope_dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(scope_mode, 0o700);
            let index_mode = fs::metadata(scope_dir.join("INDEX.md"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(index_mode, 0o400);
            let trusted_mode = fs::metadata(&trusted_dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(trusted_mode, 0o500);
        }

        #[cfg(target_os = "macos")]
        {
            assert!(mirrors_root_in(tmp.path())
                .join(".metadata_never_index")
                .exists());
        }

        // Atomic wipe immediately removes the directory path even with 0500/0400 modes.
        assert!(wipe_scope_in(&conn, tmp.path(), "srv-primary", PERSONAL));
        assert!(!scope_dir.exists());

        // Reaping cleans any tombstones deterministically.
        let server_dir = scope_dir.parent().unwrap();
        let leftover = server_dir.join(".tombstone-leftover-test");
        fs::create_dir_all(&leftover).unwrap();
        assert!(reap_tombstones_in(tmp.path()) >= 1);
        assert!(!leftover.exists());
    }

    #[test]
    fn org_scope_redacts_secrets_and_hides_org_name_from_path() {
        let mut conn = test_connection();
        let tmp = tempfile::tempdir().expect("tempdir");

        let org_store = "org:secret-acme-corp";
        save_topic_card_conn(
            &mut conn,
            &SaveCardRequest {
                store_key: org_store.to_owned(),
                org_id: Some("secret-acme-corp".to_owned()),
                topic_key: Some("auth-notes".to_owned()),
                title: Some("Auth Notes".to_owned()),
                triggers: vec!["auth".to_owned()],
                add_claims: vec![
                    "Do not leak sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789".to_owned(),
                ],
                created_by: "test".to_owned(),
                ..Default::default()
            },
            1_700_002_000_000,
        )
        .expect("seed org topic");

        let scope_dir = sync_scope_in(
            &conn,
            tmp.path(),
            "srv-primary",
            org_store,
            Some("secret-acme-corp"),
        )
        .expect("sync org scope");

        assert!(!scope_dir.to_string_lossy().contains("secret-acme-corp"));
        let body = fs::read_to_string(scope_dir.join("topics/auth-notes.md")).unwrap();
        assert!(!body.contains("sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789"));
        assert!(body.contains("<redacted>"));
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlink_inside_mirror_tree() {
        use std::os::unix::fs::symlink;

        let conn = test_connection();
        let tmp = tempfile::tempdir().expect("tempdir");
        let salt = load_or_create_host_salt(&conn).expect("salt");
        let scope_dir = scope_dir_in(tmp.path(), &salt, "srv-primary", PERSONAL);
        fs::create_dir_all(&scope_dir).unwrap();

        let outside = tmp.path().join("outside-target");
        fs::create_dir_all(&outside).unwrap();
        symlink(&outside, scope_dir.join("topics")).unwrap();

        let err = sync_scope_in(&conn, tmp.path(), "srv-primary", PERSONAL, None)
            .expect_err("must reject symlinked topics dir");
        assert!(err.contains("symlink") || err.contains("symlink-safe"));
    }

    #[test]
    fn wipe_scope_matching_project_scope_wipes_only_that_org_project() {
        let mut conn = test_connection();
        let tmp = tempfile::tempdir().expect("tempdir");

        let org_id = "org-acme";
        let proj_a_hash = crate::server::shares::org_project_key_str(org_id, "proj-a");
        let proj_b_hash = crate::server::shares::org_project_key_str(org_id, "proj-b");
        let store_a = format!("org:{org_id}:{proj_a_hash}");
        let store_b = format!("org:{org_id}:{proj_b_hash}");

        for (store, org, title) in [
            (store_a.as_str(), Some(org_id), "Project A Secret"),
            (store_b.as_str(), Some(org_id), "Project B Note"),
            (PERSONAL, None, "Personal Note"),
        ] {
            save_topic_card_conn(
                &mut conn,
                &SaveCardRequest {
                    store_key: store.to_owned(),
                    org_id: org.map(str::to_owned),
                    topic_key: Some("note".to_owned()),
                    title: Some(title.to_owned()),
                    triggers: vec!["note".to_owned()],
                    add_claims: vec![title.to_owned()],
                    created_by: "test".to_owned(),
                    ..Default::default()
                },
                1_700_003_000_000,
            )
            .expect("seed topic");
        }

        let dir_a = sync_scope_in(
            &conn,
            tmp.path(),
            sikemux_accounts::CLOUD_SERVER_ID,
            &store_a,
            Some(org_id),
        )
        .expect("sync A");
        let dir_b = sync_scope_in(
            &conn,
            tmp.path(),
            sikemux_accounts::CLOUD_SERVER_ID,
            &store_b,
            Some(org_id),
        )
        .expect("sync B");
        let dir_p = sync_scope_in(
            &conn,
            tmp.path(),
            sikemux_accounts::CLOUD_SERVER_ID,
            PERSONAL,
            None,
        )
        .expect("sync personal");
        assert!(dir_a.exists() && dir_b.exists() && dir_p.exists());

        let wiped = wipe_scope_matching_in(
            &conn,
            tmp.path(),
            sikemux_accounts::CLOUD_SERVER_ID,
            "project:org-acme:proj-a",
        );
        assert!(wiped, "Project A mirror should be wiped");
        assert!(!dir_a.exists(), "Project A mirror must be removed");
        assert!(dir_b.exists(), "Project B mirror must stay intact");
        assert!(dir_p.exists(), "Personal mirror must stay intact");
    }

    #[test]
    fn p0_5_wipe_org_scope_preserves_project_mirrors_and_isolates_ee_servers() {
        let mut conn = test_connection();
        let tmp = tempfile::tempdir().expect("tempdir");

        let srv_a = "srv_a1a1a1a1a1a1a1a1";
        let srv_b = "srv_b2b2b2b2b2b2b2b2";
        let raw_org = "AcmeCorp";
        let canon_a = format!("{srv_a}/{raw_org}");
        let canon_b = format!("{srv_b}/{raw_org}");

        let store_org_a = format!("org:{canon_a}");
        let store_wide_a = format!("org:{canon_a}:wide");
        let ee_proj_hash =
            crate::cloud_state::brain::org_project_key_for_server(raw_org, srv_a, "proj-1");
        let store_proj_a = format!("org:{canon_a}:{ee_proj_hash}");
        let store_org_b = format!("org:{canon_b}");

        for (store, org, title) in [
            (store_org_a.as_str(), canon_a.as_str(), "EE A Org Wide"),
            (store_wide_a.as_str(), canon_a.as_str(), "EE A Wide"),
            (store_proj_a.as_str(), canon_a.as_str(), "EE A Project 1"),
            (store_org_b.as_str(), canon_b.as_str(), "EE B Org Wide"),
        ] {
            save_topic_card_conn(
                &mut conn,
                &SaveCardRequest {
                    store_key: store.to_owned(),
                    org_id: Some(org.to_owned()),
                    topic_key: Some("note".to_owned()),
                    title: Some(title.to_owned()),
                    triggers: vec!["note".to_owned()],
                    add_claims: vec![title.to_owned()],
                    created_by: "test".to_owned(),
                    ..Default::default()
                },
                1_700_004_000_000,
            )
            .expect("seed topic");
        }

        let dir_org_a = sync_scope_in(&conn, tmp.path(), srv_a, &store_org_a, Some(&canon_a))
            .expect("sync org A");
        let dir_wide_a = sync_scope_in(&conn, tmp.path(), srv_a, &store_wide_a, Some(&canon_a))
            .expect("sync wide A");
        let dir_proj_a = sync_scope_in(&conn, tmp.path(), srv_a, &store_proj_a, Some(&canon_a))
            .expect("sync proj A");
        let dir_org_b = sync_scope_in(&conn, tmp.path(), srv_b, &store_org_b, Some(&canon_b))
            .expect("sync org B");
        assert!(
            dir_org_a.exists() && dir_wide_a.exists() && dir_proj_a.exists() && dir_org_b.exists()
        );

        // Wiping org-wide scope on srv_a must remove ONLY org-wide mirrors for srv_a,
        // preserving granted project mirrors (member -> guest downgrade) and srv_b.
        assert!(wipe_scope_matching_in(
            &conn,
            tmp.path(),
            srv_a,
            "org:AcmeCorp"
        ));
        assert!(!dir_org_a.exists(), "srv_a org-wide mirror must be wiped");
        assert!(!dir_wide_a.exists(), "srv_a :wide mirror must be wiped");
        assert!(
            dir_proj_a.exists(),
            "srv_a granted project mirror must NOT be wiped by org-wide wipe"
        );
        assert!(
            dir_org_b.exists(),
            "srv_b org mirror with same raw slug must NOT be wiped"
        );

        // Wiping the specific mixed-case EE project scope must match lowercased EE hash.
        assert!(wipe_scope_matching_in(
            &conn,
            tmp.path(),
            srv_a,
            "project:AcmeCorp:proj-1"
        ));
        assert!(!dir_proj_a.exists(), "srv_a project mirror must be wiped");
        assert!(dir_org_b.exists(), "srv_b org mirror still intact");
    }
}
