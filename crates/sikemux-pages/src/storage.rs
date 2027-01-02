use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::LazyLock;
use std::time::{Duration, UNIX_EPOCH};

use regex::Regex;
use sha2::{Digest, Sha256};

const ZSTD_LEVEL: i32 = 3;
pub(crate) const BLOBS_FOLDER: &str = "blobs";
const CARDS_FOLDER: &str = "cards";
pub(crate) const BLOB_MARKER: &str = ";sikemux-blob=";
const BLOB_GC_MIN_AGE: Duration = Duration::from_secs(10 * 60);
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

static DATA_BASE64: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(clippy::expect_used, reason = "the pattern is a constant")]
    Regex::new(r"data:([a-zA-Z0-9.+/-]+);base64,([A-Za-z0-9+/=]{1024,})")
        .expect("data base64 pattern")
});

pub(crate) static DATA_BLOB: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(clippy::expect_used, reason = "the pattern is a constant")]
    Regex::new(r"data:([a-zA-Z0-9.+/-]+);sikemux-blob=([0-9a-f]{64})").expect("data blob pattern")
});

pub fn is_page_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn is_internal_page_url(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url.trim()) else {
        return false;
    };
    if parsed.scheme() == "file" {
        if !matches!(parsed.host_str(), None | Some("" | "localhost")) {
            return false;
        }
        return parsed
            .to_file_path()
            .ok()
            .is_some_and(|path| page_id_of(&path).is_some())
            || parsed
                .path_segments()
                .and_then(|mut segments| segments.next_back())
                .is_some_and(|name| page_id_of(Path::new(name)).is_some());
    }
    if parsed.scheme() != "http" {
        return false;
    }
    if !matches!(parsed.host_str(), Some("127.0.0.1" | "localhost")) {
        return false;
    }
    parsed
        .path_segments()
        .and_then(|mut segments| segments.next())
        .is_some_and(is_page_id)
}

/// The id of the page a desk tab at `url` shows, if it shows one.
pub fn page_id_in_url(url: &str) -> Option<String> {
    if !is_internal_page_url(url) {
        return None;
    }
    let parsed = url::Url::parse(url.trim()).ok()?;
    let name = parsed.path_segments()?.next_back()?;
    page_id_of(Path::new(name)).map(str::to_owned)
}

pub fn page_id_of(file: &Path) -> Option<&str> {
    let name = file.file_name()?.to_str()?;
    let id = name
        .strip_suffix(".html.zst")
        .or_else(|| name.strip_suffix(".html"))
        .or_else(|| file.file_stem()?.to_str())?;
    is_page_id(id).then_some(id)
}

pub fn is_compressed_page(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(".html.zst"))
}

pub fn compressed_file(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.html.zst"))
}

pub fn page_file(dir: &Path, id: &str) -> Option<PathBuf> {
    if !is_page_id(id) {
        return None;
    }
    let compressed = compressed_file(dir, id);
    compressed.is_file().then_some(compressed)
}

pub fn source_file(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.source"))
}

pub fn media_folder(dir: &Path, id: &str) -> PathBuf {
    dir.join(id)
}

pub fn written_in_file(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.written-in"))
}

pub fn written_in(dir: &Path, id: &str) -> Option<PathBuf> {
    let named = std::fs::read_to_string(written_in_file(dir, id)).ok()?;
    Some(PathBuf::from(named)).filter(|folder| folder.is_dir())
}

pub(crate) fn blobs_dir(dir: &Path) -> PathBuf {
    dir.join(BLOBS_FOLDER)
}

fn unique_temp_path(dir: &Path, prefix: &str) -> PathBuf {
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(".{prefix}.tmp.{}.{seq}", std::process::id()))
}

fn write_blob(dir: &Path, hash: &str, raw: &[u8]) -> std::io::Result<()> {
    let folder = blobs_dir(dir);
    let target = folder.join(hash);
    if target.is_file() {
        return Ok(());
    }
    std::fs::create_dir_all(&folder)?;
    let temp = unique_temp_path(&folder, hash);
    if let Err(error) = std::fs::write(&temp, raw) {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&temp, &target) {
        let _ = std::fs::remove_file(&temp);
        if !target.is_file() {
            return Err(error);
        }
    }
    Ok(())
}

/// Extracts large base64 `data:` payloads into `{dir}/blobs/{sha256}` so shared assets deduplicate.
fn dehydrate_html<'a>(dir: &Path, html: &'a str) -> std::io::Result<Cow<'a, str>> {
    use base64::Engine as _;
    if !html.contains(";base64,") {
        return Ok(Cow::Borrowed(html));
    }
    let mut failure: Option<std::io::Error> = None;
    let replaced = DATA_BASE64.replace_all(html, |found: &regex::Captures| {
        if failure.is_some() {
            return found[0].to_owned();
        }
        let mime = &found[1];
        let b64 = &found[2];
        let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(b64) else {
            return found[0].to_owned();
        };
        if base64::engine::general_purpose::STANDARD.encode(&raw) != b64 {
            return found[0].to_owned();
        }
        let hash = hex::encode(Sha256::digest(&raw));
        if let Err(error) = write_blob(dir, &hash, &raw) {
            failure = Some(error);
            return found[0].to_owned();
        }
        format!("data:{mime}{BLOB_MARKER}{hash}")
    });
    if let Some(error) = failure {
        return Err(error);
    }
    Ok(replaced)
}

fn hydrate_html<'a>(dir: Option<&Path>, html: &'a str) -> Cow<'a, str> {
    use base64::Engine as _;
    if !html.contains(BLOB_MARKER) {
        return Cow::Borrowed(html);
    }
    let Some(dir) = dir else {
        return Cow::Borrowed(html);
    };
    let folder = blobs_dir(dir);
    let mut cache: HashMap<String, String> = HashMap::new();
    DATA_BLOB.replace_all(html, |found: &regex::Captures| {
        let mime = &found[1];
        let hash = &found[2];
        if let Some(encoded) = cache.get(hash) {
            return format!("data:{mime};base64,{encoded}");
        }
        let Ok(raw) = std::fs::read(folder.join(hash)) else {
            return found[0].to_owned();
        };
        let encoded = base64::engine::general_purpose::STANDARD.encode(&raw);
        cache.insert(hash.to_owned(), encoded.clone());
        format!("data:{mime};base64,{encoded}")
    })
}

pub(crate) fn read_raw_html_file(path: &Path) -> std::io::Result<String> {
    let bytes = std::fs::read(path)?;
    let decoded = zstd::stream::decode_all(bytes.as_slice())?;
    String::from_utf8(decoded)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
}

pub fn read_file_html(path: &Path) -> std::io::Result<String> {
    let html = read_raw_html_file(path)?;
    Ok(hydrate_html(path.parent(), &html).into_owned())
}

pub fn read_html(dir: &Path, id: &str) -> std::io::Result<String> {
    let path = page_file(dir, id)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "page not found"))?;
    read_file_html(&path)
}

pub fn write_compressed_html(dir: &Path, id: &str, html: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let dehydrated = dehydrate_html(dir, html)?;
    let compressed = zstd::stream::encode_all(dehydrated.as_bytes(), ZSTD_LEVEL)?;
    let target = compressed_file(dir, id);
    let temp = unique_temp_path(dir, id);
    if let Err(error) = std::fs::write(&temp, compressed) {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&temp, &target) {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    let _ = std::fs::remove_dir_all(cards_folder(dir, id));
    Ok(target)
}

fn cards_folder(dir: &Path, id: &str) -> PathBuf {
    dir.join(CARDS_FOLDER).join(id)
}

/// Where the Library's picture of a kept page is, taken or not, in the dark theme or the light.
/// The name carries when the page was written, so a page written again has no picture yet.
pub fn card_picture_file(dir: &Path, id: &str, dark: bool) -> Option<PathBuf> {
    let written = page_file(dir, id)?.metadata().ok()?.modified().ok()?;
    let stamp = written.duration_since(UNIX_EPOCH).ok()?.as_millis();
    let theme = if dark { "dark" } else { "light" };
    Some(cards_folder(dir, id).join(format!("{theme}-{stamp}.jpg")))
}

/// Keeps `picture` at `file`, unless the page was written again since `file` was named.
pub fn keep_card_picture(
    dir: &Path,
    id: &str,
    dark: bool,
    file: &Path,
    picture: &[u8],
) -> std::io::Result<bool> {
    if card_picture_file(dir, id, dark).as_deref() != Some(file) {
        return Ok(false);
    }
    let folder = cards_folder(dir, id);
    std::fs::create_dir_all(&folder)?;
    let temp = unique_temp_path(&folder, id);
    let kept = std::fs::write(&temp, picture).and_then(|()| std::fs::rename(&temp, file));
    if kept.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    kept.map(|()| true)
}

pub fn remove_page_files(dir: &Path, id: &str) {
    let _ = std::fs::remove_dir_all(cards_folder(dir, id));
    let _ = std::fs::remove_file(compressed_file(dir, id));
    let _ = std::fs::remove_file(dir.join(format!("{id}.jpg")));
    let _ = std::fs::remove_file(written_in_file(dir, id));
    let _ = std::fs::remove_file(source_file(dir, id));
    let _ = std::fs::remove_dir_all(media_folder(dir, id));
}

/// Deletes unreferenced blobs older than the in-flight write grace window.
pub fn gc_blobs(dir: &Path) -> usize {
    gc_blobs_older_than(dir, BLOB_GC_MIN_AGE)
}

pub(crate) fn gc_blobs_older_than(dir: &Path, min_age: Duration) -> usize {
    let folder = blobs_dir(dir);
    let Ok(blob_entries) = std::fs::read_dir(&folder) else {
        return 0;
    };
    let blobs: Vec<(PathBuf, String, Option<Duration>)> = blob_entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if !path.is_file() {
                return None;
            }
            let name = path.file_name()?.to_str()?.to_owned();
            if name.starts_with('.') {
                return None;
            }
            let age = entry
                .metadata()
                .ok()
                .and_then(|meta| meta.modified().ok())
                .and_then(|modified| modified.elapsed().ok());
            Some((path, name, age))
        })
        .collect();
    if blobs.is_empty() {
        return 0;
    }

    let Ok(page_entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut referenced = HashSet::new();
    for entry in page_entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let is_page = name.strip_suffix(".html.zst").is_some_and(is_page_id);
        if !is_page {
            continue;
        }
        let Ok(raw_html) = read_raw_html_file(&path) else {
            return 0;
        };
        if raw_html.contains(BLOB_MARKER) {
            for found in DATA_BLOB.captures_iter(&raw_html) {
                referenced.insert(found[2].to_owned());
            }
        }
    }

    let mut removed = 0usize;
    for (path, name, age) in blobs {
        if referenced.contains(&name) {
            continue;
        }
        if !min_age.is_zero() && age.is_none_or(|age| age < min_age) {
            continue;
        }
        if std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}
