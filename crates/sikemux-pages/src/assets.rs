use std::path::{Path, PathBuf};

use crate::build::content_type;
use crate::html::{network_closed_lazy, prepare};
use crate::share::{inline_local_scripts_and_styles, STANDALONE_LIMIT};
use crate::storage::{
    blobs_dir, is_page_id, media_folder, page_file, read_raw_html_file, written_in, BLOBS_FOLDER,
    BLOB_MARKER, DATA_BLOB,
};
use crate::{MAX_PAGE_ASSET_CHUNK_BYTES, MAX_PAGE_BYTES};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageAssetChunk {
    pub bytes: Vec<u8>,
    pub content_type: String,
    pub offset: u64,
    pub total_size: u64,
    pub etag: String,
}

/// Validates a relative asset path, decoding percent escapes and rejecting traversal/hidden entries.
pub fn safe_relative(asset: &str) -> Option<PathBuf> {
    let path = asset.trim().split(['?', '#']).next().unwrap_or_default();
    if path.is_empty()
        || path.starts_with('/')
        || path.starts_with("//")
        || path.contains(':')
        || path.contains('\\')
    {
        return None;
    }
    let mut relative = PathBuf::new();
    for segment in path.split('/') {
        if segment.is_empty() {
            return None;
        }
        let decoded = sikemux_base::http::percent_decode(segment)?;
        if decoded.is_empty()
            || decoded == "."
            || decoded == ".."
            || decoded.starts_with('.')
            || decoded.contains('/')
            || decoded.contains('\\')
            || decoded.contains('\0')
        {
            return None;
        }
        relative.push(decoded);
    }
    (!relative.as_os_str().is_empty()).then_some(relative)
}

fn is_blob_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn blob_mime_in_page(page_path: &Path, hash: &str) -> Option<String> {
    let raw = read_raw_html_file(page_path).ok()?;
    if !raw.contains(BLOB_MARKER) {
        return None;
    }
    DATA_BLOB.captures_iter(&raw).find_map(|found| {
        if &found[2] == hash {
            Some(found[1].to_owned())
        } else {
            None
        }
    })
}

fn file_etag(metadata: &std::fs::Metadata) -> String {
    let modified_ns = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0u128, |duration| duration.as_nanos());
    format!("\"{:x}-{:x}\"", metadata.len(), modified_ns)
}

/// Reads page `id` for lazy streaming, rewriting blobs to `{id}/blobs/<sha256>` with locked-down CSP.
pub fn read_lazy_html(dir: &Path, id: &str) -> Result<String, String> {
    if !is_page_id(id) {
        return Err("invalid artifact id".into());
    }
    let path = page_file(dir, id).ok_or_else(|| "that artifact could not be found".to_owned())?;
    let raw =
        read_raw_html_file(&path).map_err(|_| "that artifact could not be found".to_owned())?;
    let blob_root = blobs_dir(dir);
    let rewritten = if raw.contains(BLOB_MARKER) {
        DATA_BLOB
            .replace_all(&raw, |found: &regex::Captures| {
                let hash = &found[2];
                if blob_root.join(hash).is_file() {
                    format!("{id}/{BLOBS_FOLDER}/{hash}")
                } else {
                    found[0].to_owned()
                }
            })
            .into_owned()
    } else {
        raw
    };
    let page = if let Some(folder) = written_in(dir, id) {
        let mut total = rewritten.len();
        inline_local_scripts_and_styles(
            &rewritten,
            &folder,
            &mut total,
            MAX_PAGE_BYTES,
            &STANDALONE_LIMIT,
        )?
    } else {
        rewritten
    };
    Ok(network_closed_lazy(&prepare(&page)))
}

/// Reads a bounded byte range (at most 1 MiB) of an asset strictly belonging to page `id`.
pub fn read_page_asset(
    dir: &Path,
    id: &str,
    asset: &str,
    offset: u64,
    length: Option<u64>,
) -> Result<PageAssetChunk, String> {
    use std::io::{Read, Seek, SeekFrom};

    if !is_page_id(id) {
        return Err("invalid artifact id".into());
    }
    let page_path =
        page_file(dir, id).ok_or_else(|| "that artifact could not be found".to_owned())?;
    let relative = safe_relative(asset).ok_or_else(|| "invalid asset path".to_owned())?;

    let parts: Vec<&std::ffi::OsStr> = relative.iter().collect();
    let (target, mime, fixed_etag) = match parts.as_slice() {
        [first, second] if *first == BLOBS_FOLDER => {
            let hash = second
                .to_str()
                .filter(|hash| is_blob_hash(hash))
                .ok_or_else(|| "that asset is not found".to_owned())?;
            let mime = blob_mime_in_page(&page_path, hash)
                .ok_or_else(|| "that asset is not found".to_owned())?;
            let canon_blobs = sikemux_process::files::real_path(blobs_dir(dir))
                .map_err(|_| "that asset is not found".to_owned())?;
            let canon_target = sikemux_process::files::real_path(canon_blobs.join(hash))
                .map_err(|_| "that asset is not found".to_owned())?;
            if !canon_target.starts_with(&canon_blobs) || !canon_target.is_file() {
                return Err("that asset is not found".into());
            }
            (canon_target, mime, Some(format!("\"{hash}\"")))
        }
        _ => {
            let canon_media = sikemux_process::files::real_path(media_folder(dir, id))
                .map_err(|_| "that asset is not found".to_owned())?;
            let canon_target = sikemux_process::files::real_path(canon_media.join(&relative))
                .map_err(|_| "that asset is not found".to_owned())?;
            if !canon_target.starts_with(&canon_media) || !canon_target.is_file() {
                return Err("that asset is not found".into());
            }
            let named = content_type(&canon_target);
            let mime = if named == "application/octet-stream" {
                sikemux_base::http::mime_of(&canon_target)
                    .unwrap_or(named)
                    .to_owned()
            } else {
                named.to_owned()
            };
            (canon_target, mime, None)
        }
    };

    let mut file =
        std::fs::File::open(&target).map_err(|_| "that asset is not found".to_owned())?;
    let metadata = file
        .metadata()
        .map_err(|_| "that asset is not found".to_owned())?;
    let total_size = metadata.len();
    let etag = fixed_etag.unwrap_or_else(|| file_etag(&metadata));
    let want = length
        .unwrap_or(MAX_PAGE_ASSET_CHUNK_BYTES)
        .min(MAX_PAGE_ASSET_CHUNK_BYTES);

    if offset >= total_size || want == 0 {
        return Ok(PageAssetChunk {
            bytes: Vec::new(),
            content_type: mime,
            offset,
            total_size,
            etag,
        });
    }

    let to_read = want.min(total_size - offset);
    file.seek(SeekFrom::Start(offset))
        .map_err(|error| format!("could not read asset: {error}"))?;
    let mut bytes = Vec::with_capacity(to_read as usize);
    file.take(to_read)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("could not read asset: {error}"))?;

    Ok(PageAssetChunk {
        bytes,
        content_type: mime,
        offset,
        total_size,
        etag,
    })
}
