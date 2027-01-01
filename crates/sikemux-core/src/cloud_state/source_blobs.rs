//! Local LRU cache for decrypted Tier-2 research source blobs (256 MiB per scope, 1 GiB host-wide).
//!
//! Stores immutable content-addressed source blobs under `<cache_base>/source-blobs/<scope_hash>/<sha256>.bin`
//! with `0700`/`0600` permissions and symlink-safe atomic writes. Excluded from Cloud State sync.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use sikemux_process::files::write_atomic;
use uuid::Uuid;

pub const MAX_SCOPE_SOURCE_BLOB_CACHE_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_HOST_SOURCE_BLOB_CACHE_BYTES: u64 = 1024 * 1024 * 1024;

const SOURCE_BLOBS_DIR: &str = "source-blobs";
const SOURCE_BLOB_SCOPE_DOMAIN: &[u8] = b"sikemux-source-blobs-v1:";

#[derive(Clone, Debug)]
pub struct SourceBlobCache {
    root: PathBuf,
    max_scope_bytes: u64,
    max_host_bytes: u64,
}

impl SourceBlobCache {
    pub fn new(cache_base: &Path) -> Self {
        Self::with_limits(
            cache_base,
            MAX_SCOPE_SOURCE_BLOB_CACHE_BYTES,
            MAX_HOST_SOURCE_BLOB_CACHE_BYTES,
        )
    }

    pub fn default_host() -> Self {
        let base = sikemux_process::paths::cache_dir()
            .unwrap_or_else(|| std::env::temp_dir().join("sikemux-cache"));
        Self::new(&base)
    }

    pub fn with_limits(cache_base: &Path, max_scope_bytes: u64, max_host_bytes: u64) -> Self {
        Self {
            root: cache_base.join(SOURCE_BLOBS_DIR),
            max_scope_bytes,
            max_host_bytes,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn scope_dir(&self, scope_id: &str) -> PathBuf {
        let mut hasher = blake3::Hasher::new();
        hasher.update(SOURCE_BLOB_SCOPE_DOMAIN);
        hasher.update(scope_id.as_bytes());
        let digest = hasher.finalize();
        let hex_dir = hex::encode(&digest.as_bytes()[..16]);
        self.root.join(hex_dir)
    }

    fn blob_path(&self, scope_id: &str, content_sha256: &str) -> Result<PathBuf, String> {
        validate_blob_key(content_sha256)?;
        Ok(self
            .scope_dir(scope_id)
            .join(format!("{content_sha256}.bin")))
    }

    /// Reads a cached source blob and refreshes its mtime for LRU ordering.
    pub fn get(&self, scope_id: &str, content_sha256: &str) -> Option<Vec<u8>> {
        let path = self.blob_path(scope_id, content_sha256).ok()?;
        let meta = fs::symlink_metadata(&path).ok()?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return None;
        }
        let bytes = fs::read(&path).ok()?;
        if let Ok(file) = fs::OpenOptions::new().write(true).open(&path) {
            let _ = file.set_modified(SystemTime::now());
        }
        Some(bytes)
    }

    /// Stores a source blob and enforces per-scope (256 MiB) and host-wide (1 GiB) LRU budgets.
    /// Returns `Ok(false)` when a single blob exceeds the configured cap and was not cached.
    pub fn put(&self, scope_id: &str, content_sha256: &str, bytes: &[u8]) -> Result<bool, String> {
        let size = bytes.len() as u64;
        if size > self.max_scope_bytes || size > self.max_host_bytes {
            return Ok(false);
        }
        let scope_dir = self.scope_dir(scope_id);
        let path = self.blob_path(scope_id, content_sha256)?;
        ensure_dir_secure(&self.root)?;
        ensure_dir_secure(&scope_dir)?;
        if let Ok(meta) = fs::symlink_metadata(&path) {
            if meta.file_type().is_symlink() {
                return Err(format!("refusing to follow symlink at {}", path.display()));
            }
        }
        write_atomic(&path, bytes, true)
            .map_err(|e| format!("write cached source blob {}: {e}", path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        }
        if let Ok(file) = fs::OpenOptions::new().write(true).open(&path) {
            let _ = file.set_modified(SystemTime::now());
        }
        self.evict_scope_over_budget(&scope_dir, &path);
        self.evict_host_over_budget(&path);
        Ok(true)
    }

    /// Atomically removes all cached source blobs for `scope_id` (e.g. on sign-out or 403 revoke).
    pub fn evict_scope(&self, scope_id: &str) {
        let dir = self.scope_dir(scope_id);
        if !dir.exists() {
            return;
        }
        let tombstone = self.root.join(format!(".tombstone-{}", Uuid::new_v4()));
        if fs::rename(&dir, &tombstone).is_ok() {
            let _ = fs::remove_dir_all(&tombstone);
        } else {
            let _ = fs::remove_dir_all(&dir);
        }
    }

    pub fn scope_bytes(&self, scope_id: &str) -> u64 {
        collect_bin_files(&self.scope_dir(scope_id))
            .into_iter()
            .map(|entry| entry.size)
            .sum()
    }

    pub fn total_bytes(&self) -> u64 {
        collect_all_bin_files(&self.root)
            .into_iter()
            .map(|entry| entry.size)
            .sum()
    }

    fn evict_scope_over_budget(&self, scope_dir: &Path, keep: &Path) {
        let mut entries = collect_bin_files(scope_dir);
        evict_oldest_until(&mut entries, self.max_scope_bytes, keep);
    }

    fn evict_host_over_budget(&self, keep: &Path) {
        let mut entries = collect_all_bin_files(&self.root);
        evict_oldest_until(&mut entries, self.max_host_bytes, keep);
    }
}

struct CachedFile {
    path: PathBuf,
    size: u64,
    modified: SystemTime,
}

fn validate_blob_key(key: &str) -> Result<(), String> {
    if key.is_empty()
        || key.len() > 128
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(format!("invalid source blob key `{key}`"));
    }
    Ok(())
}

fn ensure_dir_secure(dir: &Path) -> Result<(), String> {
    if let Ok(meta) = fs::symlink_metadata(dir) {
        if meta.file_type().is_symlink() {
            return Err(format!("refusing to follow symlink at {}", dir.display()));
        }
    }
    fs::create_dir_all(dir).map_err(|e| format!("create dir {}: {e}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn collect_bin_files(dir: &Path) -> Vec<CachedFile> {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in read_dir.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("bin") {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        out.push(CachedFile {
            path,
            size: meta.len(),
            modified,
        });
    }
    out
}

fn collect_all_bin_files(root: &Path) -> Vec<CachedFile> {
    let Ok(read_dir) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in read_dir.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        out.extend(collect_bin_files(&path));
    }
    out
}

fn evict_oldest_until(entries: &mut [CachedFile], budget: u64, keep: &Path) {
    let mut total: u64 = entries.iter().map(|e| e.size).sum();
    if total <= budget {
        return;
    }
    sikemux_base::sort::by(entries, |a, b| {
        a.modified
            .cmp(&b.modified)
            .then_with(|| a.path.cmp(&b.path))
    });
    for entry in entries.iter() {
        if total <= budget {
            break;
        }
        if entry.path == keep {
            continue;
        }
        if fs::remove_file(&entry.path).is_ok() {
            total = total.saturating_sub(entry.size);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tempfile::TempDir;

    fn set_age(cache: &SourceBlobCache, scope: &str, key: &str, secs_ago: u64) {
        let path = cache.blob_path(scope, key).unwrap();
        let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        let ts = SystemTime::now()
            .checked_sub(Duration::from_secs(secs_ago))
            .unwrap_or(SystemTime::UNIX_EPOCH);
        file.set_modified(ts).unwrap();
    }

    #[test]
    fn source_blob_cache_enforces_scope_and_host_lru_caps() {
        let tmp = TempDir::new().unwrap();
        // Per-scope cap = 100 bytes, host cap = 160 bytes.
        let cache = SourceBlobCache::with_limits(tmp.path(), 100, 160);

        assert!(cache.put("org:alpha", "sha_a1", &[1u8; 45]).unwrap());
        set_age(&cache, "org:alpha", "sha_a1", 300);
        assert!(cache.put("org:alpha", "sha_a2", &[2u8; 45]).unwrap());
        set_age(&cache, "org:alpha", "sha_a2", 200);
        assert_eq!(cache.scope_bytes("org:alpha"), 90);

        // Touch sha_a1 via get() so sha_a2 becomes the oldest in org:alpha.
        assert_eq!(cache.get("org:alpha", "sha_a1").unwrap().len(), 45);
        set_age(&cache, "org:alpha", "sha_a1", 10);

        // Inserting sha_a3 (45B -> 135B > 100B scope cap) must evict sha_a2, keeping sha_a1 + sha_a3.
        assert!(cache.put("org:alpha", "sha_a3", &[3u8; 45]).unwrap());
        set_age(&cache, "org:alpha", "sha_a3", 5);
        assert!(cache.get("org:alpha", "sha_a2").is_none());
        assert!(cache.get("org:alpha", "sha_a1").is_some());
        assert!(cache.get("org:alpha", "sha_a3").is_some());
        assert_eq!(cache.scope_bytes("org:alpha"), 90);

        // Make org:alpha entries older, then fill org:beta up to 90B -> total 180B > 160B host cap.
        set_age(&cache, "org:alpha", "sha_a1", 500);
        set_age(&cache, "org:alpha", "sha_a3", 400);
        assert!(cache.put("org:beta", "sha_b1", &[4u8; 45]).unwrap());
        set_age(&cache, "org:beta", "sha_b1", 20);
        assert!(cache.put("org:beta", "sha_b2", &[5u8; 45]).unwrap());

        assert!(cache.total_bytes() <= 160);
        assert!(
            cache.get("org:alpha", "sha_a1").is_none(),
            "oldest host-wide blob must be evicted under host cap"
        );
        assert!(cache.get("org:beta", "sha_b2").is_some());

        // Oversized single blob returns Ok(false) without failing.
        assert!(!cache.put("org:beta", "sha_huge", &[9u8; 120]).unwrap());

        // Scope eviction clears only target scope.
        cache.evict_scope("org:beta");
        assert_eq!(cache.scope_bytes("org:beta"), 0);
        assert!(cache.get("org:alpha", "sha_a3").is_some());
    }
}
