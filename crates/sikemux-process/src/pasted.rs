//! Shared storage helpers for files and pictures pasted into chats, used by both the
//! desktop app (for local `Place::This` pastes without a core RPC) and the core (for remote
//! devices and terminals).

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_STEM_CHARS: usize = 100;
const MAX_EXTENSION_CHARS: usize = 10;

pub const TOO_LARGE: &str = "a file sent to a chat can be at most 10 MB";

static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

/// The app's `pasted` folder, in the cache folder that goes with the data folder it
/// hands the core.
pub fn pasted_dir(data_dir: &Path) -> Option<PathBuf> {
    Some(cache_dir(data_dir)?.join("pasted"))
}

/// The cache folders sit side by side under one root, each named like its data folder.
#[cfg(not(windows))]
fn cache_dir(data_dir: &Path) -> Option<PathBuf> {
    let root = crate::paths::cache_dir()?.parent()?.to_path_buf();
    Some(root.join(data_dir.file_name()?))
}

#[cfg(windows)]
fn cache_dir(data_dir: &Path) -> Option<PathBuf> {
    Some(data_dir.join("cache"))
}

/// Writes `bytes` atomically into `dir` under a cleaned-up `name`, never over another
/// file, enforcing `max_bytes`, and answers with its path.
pub fn save_bytes(
    dir: &Path,
    name: &str,
    mime: &str,
    bytes: &[u8],
    max_bytes: usize,
) -> Result<PathBuf, String> {
    if bytes.len() > max_bytes {
        return Err(TOO_LARGE.to_owned());
    }
    fs::create_dir_all(dir).map_err(|error| format!("could not keep the file: {error}"))?;
    let (stem, extension) = file_name(name, mime);
    let tmp = write_temp(dir, bytes)?;
    match publish_unique(dir, &tmp, &stem, &extension) {
        Ok(path) => Ok(path),
        Err(error) => {
            let _ = fs::remove_file(&tmp);
            Err(error)
        }
    }
}

fn write_temp(dir: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!(".sikemux-pasted-{pid}-{seq}.tmp"));
        match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(mut file) => {
                let wrote = file.write_all(bytes).and_then(|()| file.sync_all());
                drop(file);
                if let Err(error) = wrote {
                    let _ = fs::remove_file(&tmp);
                    return Err(format!("could not keep the file: {error}"));
                }
                return Ok(tmp);
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("could not keep the file: {error}")),
        }
    }
    Err("could not keep the file: could not create temporary file".to_owned())
}

/// Publishes `tmp` at the first unused `{stem}{extension}` / `{stem} (n){extension}` name
/// without overwriting any existing file.
fn publish_unique(dir: &Path, tmp: &Path, stem: &str, extension: &str) -> Result<PathBuf, String> {
    for n in 0..1000 {
        let candidate = if n == 0 {
            format!("{stem}{extension}")
        } else {
            format!("{stem} ({n}){extension}")
        };
        let path = dir.join(candidate);
        match fs::hard_link(tmp, &path) {
            Ok(()) => {
                let _ = fs::remove_file(tmp);
                return Ok(path);
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::Unsupported | ErrorKind::PermissionDenied
                ) =>
            {
                // Filesystems without hard-link support fall back to create_new + rename.
                match OpenOptions::new().write(true).create_new(true).open(&path) {
                    Ok(file) => {
                        drop(file);
                        fs::rename(tmp, &path).map_err(|rename_err| {
                            let _ = fs::remove_file(&path);
                            format!("could not keep the file: {rename_err}")
                        })?;
                        return Ok(path);
                    }
                    Err(create_err) if create_err.kind() == ErrorKind::AlreadyExists => continue,
                    Err(create_err) => {
                        return Err(format!("could not keep the file: {create_err}"));
                    }
                }
            }
            Err(error) => return Err(format!("could not keep the file: {error}")),
        }
    }
    Err("too many files with that name".to_owned())
}

/// The stem and the extension, dot included, of the name a device or clipboard gave. Only
/// its last part counts, and only characters safe in any folder are kept.
pub fn file_name(name: &str, mime: &str) -> (String, String) {
    let leaf = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let cleaned: String = leaf
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || " ._-()+,@".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim().trim_start_matches('.');
    let (stem, extension) = match cleaned.rsplit_once('.') {
        Some((stem, extension))
            if !extension.is_empty()
                && extension.len() <= MAX_EXTENSION_CHARS
                && extension.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            (stem, Some(extension.to_owned()))
        }
        _ => (cleaned, None),
    };
    let stem: String = stem.trim().chars().take(MAX_STEM_CHARS).collect();
    let stem = if stem.is_empty() {
        "attachment".to_owned()
    } else {
        stem
    };
    let extension = extension.or_else(|| extension_for(mime).map(str::to_owned));
    (
        stem,
        extension.map(|ext| format!(".{ext}")).unwrap_or_default(),
    )
}

fn extension_for(mime: &str) -> Option<&'static str> {
    Some(match mime.trim().to_ascii_lowercase().as_str() {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/heic" => "heic",
        "application/pdf" => "pdf",
        "text/plain" => "txt",
        "text/markdown" => "md",
        "application/json" => "json",
        "application/zip" => "zip",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_bytes_writes_atomically_without_overwriting_or_leaving_temp_files() {
        let dir = tempfile::tempdir().expect("dir");
        let pasted = dir.path().join("pasted");
        let first = save_bytes(&pasted, "shot.png", "image/png", b"first", 1024).expect("first");
        let second = save_bytes(&pasted, "shot.png", "image/png", b"second", 1024).expect("second");
        assert_eq!(first, pasted.join("shot.png"));
        assert_eq!(second, pasted.join("shot (1).png"));
        assert_eq!(fs::read(&first).expect("read"), b"first");
        assert_eq!(fs::read(&second).expect("read"), b"second");
        let leftover_tmps: Vec<_> = fs::read_dir(&pasted)
            .expect("read_dir")
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(
            leftover_tmps.is_empty(),
            "leftover tmp files: {leftover_tmps:?}"
        );
    }

    #[test]
    fn save_bytes_rejects_oversized_payload() {
        let dir = tempfile::tempdir().expect("dir");
        let err = save_bytes(dir.path(), "big.png", "image/png", &[0u8; 11], 10)
            .expect_err("oversized must fail");
        assert_eq!(err, TOO_LARGE);
        assert!(!dir.path().join("big.png").exists());
    }
}
