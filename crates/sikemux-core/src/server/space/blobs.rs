use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

pub(crate) const MAX_BLOB_BYTES: u64 = 25 * 1024 * 1024;
pub(crate) const MAX_INLINE_BYTES: usize = 256 * 1024;
const FOLDER: &str = "space/blobs";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BlobMeta {
    pub(crate) id: String,
    pub(crate) sha256: String,
    pub(crate) name: String,
    pub(crate) path: String,
    pub(crate) bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) mime: Option<String>,
    pub(crate) created_at: u64,
}

pub(crate) struct BlobPool {
    root: Option<PathBuf>,
    memory: Mutex<HashMap<String, Vec<u8>>>,
}

impl BlobPool {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        Self {
            root: data_dir.map(|dir| dir.join(FOLDER)),
            memory: Mutex::default(),
        }
    }

    pub(crate) fn put_bytes(&self, bytes: &[u8], name: &str) -> Result<BlobMeta, String> {
        if bytes.len() as u64 > MAX_BLOB_BYTES {
            return Err(format!(
                "blob is {} bytes (max {MAX_BLOB_BYTES} bytes)",
                bytes.len()
            ));
        }
        let sha256 = sha256_hex(bytes);
        let clean_name = Path::new(name)
            .file_name()
            .and_then(|part| part.to_str())
            .filter(|part| !part.is_empty())
            .unwrap_or("artifact")
            .to_owned();
        let mime = guess_mime(&clean_name);
        let stored_path = match &self.root {
            Some(root) => {
                fs::create_dir_all(root)
                    .map_err(|error| format!("could not create space blob pool: {error}"))?;
                let target = root.join(&sha256);
                if !target.exists() {
                    let tmp = root.join(format!(".{sha256}.{}.tmp", uuid::Uuid::new_v4()));
                    fs::write(&tmp, bytes)
                        .map_err(|error| format!("could not store blob: {error}"))?;
                    if let Err(error) = fs::rename(&tmp, &target) {
                        let _ = fs::remove_file(&tmp);
                        if !target.exists() {
                            return Err(format!("could not store blob: {error}"));
                        }
                    }
                }
                target.to_string_lossy().into_owned()
            }
            None => {
                self.memory.locked().insert(sha256.clone(), bytes.to_vec());
                format!("memory://space/blobs/{sha256}")
            }
        };
        Ok(BlobMeta {
            id: sha256.clone(),
            sha256,
            name: clean_name,
            path: stored_path,
            bytes: bytes.len() as u64,
            mime,
            created_at: epoch_ms(),
        })
    }

    pub(crate) fn put_file(&self, path: &Path) -> Result<BlobMeta, String> {
        let meta = fs::metadata(path)
            .map_err(|error| format!("could not read {}: {error}", path.display()))?;
        if !meta.is_file() {
            return Err(format!("{} is not a regular file", path.display()));
        }
        if meta.len() > MAX_BLOB_BYTES {
            return Err(format!(
                "{} is {} bytes (max {MAX_BLOB_BYTES} bytes)",
                path.display(),
                meta.len()
            ));
        }
        let bytes = fs::read(path)
            .map_err(|error| format!("could not read {}: {error}", path.display()))?;
        let name = path
            .file_name()
            .and_then(|part| part.to_str())
            .unwrap_or("artifact");
        self.put_bytes(&bytes, name)
    }

    pub(crate) fn get_bytes(
        &self,
        sha256: &str,
        fallback_path: Option<&Path>,
    ) -> Result<Vec<u8>, String> {
        if !is_sha256(sha256) {
            return Err("blob id must be 64 lowercase hex characters".into());
        }
        if let Some(root) = &self.root {
            let path = root.join(sha256);
            if path.is_file() {
                return fs::read(&path)
                    .map_err(|error| format!("could not read blob {sha256}: {error}"));
            }
        }
        if let Some(bytes) = self.memory.locked().get(sha256).cloned() {
            return Ok(bytes);
        }
        if let Some(fallback) = fallback_path.filter(|path| path.is_file()) {
            return fs::read(fallback)
                .map_err(|error| format!("could not read {}: {error}", fallback.display()));
        }
        Err(format!("blob {sha256} not found"))
    }
}

pub(crate) fn is_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub(crate) fn guess_mime(name: &str) -> Option<String> {
    let ext = Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)?;
    let mime = match ext.as_str() {
        "txt" | "log" => "text/plain",
        "md" | "markdown" => "text/markdown",
        "json" | "jsonl" => "application/json",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" | "ts" | "tsx" => "text/javascript",
        "rs" | "py" | "go" | "sh" | "toml" | "yaml" | "yml" | "sql" => "text/plain",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "mp4" => "video/mp4",
        _ => return None,
    };
    Some(mime.to_owned())
}
