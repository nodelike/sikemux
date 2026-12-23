use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

use crate::build::content_type;
use crate::storage::{
    blobs_dir, is_page_id, media_folder, page_file, read_raw_html_file, written_in, BLOBS_FOLDER,
    BLOB_MARKER, DATA_BLOB,
};
use crate::MIB;

static KEPT_MEDIA: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(clippy::expect_used, reason = "the pattern is a constant")]
    Regex::new(r#"(["'(])\s*([0-9a-fA-F]{32}/[^"'()<>\s]+)\s*(["')])"#).expect("kept media pattern")
});

static SCRIPT_SRC: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(clippy::expect_used, reason = "the pattern is a constant")]
    Regex::new(r#"(?is)<script\b([^>]*?)\bsrc\s*=\s*(?:"([^"]+)"|'([^']+)')([^>]*)>\s*</script>"#)
        .expect("script src pattern")
});

static LINK_TAG: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(clippy::expect_used, reason = "the pattern is a constant")]
    Regex::new(r#"(?is)<link\b([^>]*?)>"#).expect("link tag pattern")
});

static RESOURCE_TAG: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(clippy::expect_used, reason = "the pattern is a constant")]
    Regex::new(r#"(?is)<(video|audio|source|track|img|iframe|object|embed)\b([^>]*?)>"#)
        .expect("resource tag pattern")
});

static ATTR: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(clippy::expect_used, reason = "the pattern is a constant")]
    Regex::new(r#"(?is)\b([a-z][a-z0-9-]*)\s*=\s*(?:"([^"]*)"|'([^']*)')"#)
        .expect("html attribute pattern")
});

static CLOSING_SCRIPT: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(clippy::expect_used, reason = "the pattern is a constant")]
    Regex::new(r#"(?i)</script"#).expect("closing script pattern")
});

static CLOSING_STYLE: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(clippy::expect_used, reason = "the pattern is a constant")]
    Regex::new(r#"(?i)</style"#).expect("closing style pattern")
});

fn safe_under(root: &Path, reference: &str) -> Option<PathBuf> {
    let path = reference
        .trim()
        .split(['?', '#'])
        .next()
        .unwrap_or_default();
    if path.is_empty()
        || path.starts_with('/')
        || path.starts_with("//")
        || path.contains(':')
        || path.contains('\\')
    {
        return None;
    }
    let mut relative = PathBuf::new();
    for segment in path.split('/').filter(|segment| !segment.is_empty()) {
        if segment == "." {
            continue;
        }
        if segment == ".." || segment.starts_with('.') || segment.contains('\0') {
            return None;
        }
        relative.push(segment);
    }
    if relative.as_os_str().is_empty() {
        return None;
    }
    let base = sikemux_process::files::real_path(root).ok()?;
    let found = sikemux_process::files::real_path(base.join(relative)).ok()?;
    (found.starts_with(&base) && found.is_file()).then_some(found)
}

pub(crate) struct InlineLimit {
    action: &'static str,
    limit: &'static str,
    embedded_error: &'static str,
}

const SHARE_LIMIT: InlineLimit = InlineLimit {
    action: "share",
    limit: "25 MiB",
    embedded_error: "cannot be shared through a link",
};

pub(crate) const STANDALONE_LIMIT: InlineLimit = InlineLimit {
    action: "view",
    limit: "10 MiB",
    embedded_error: "cannot be viewed on this device",
};

pub(crate) const PREVIEW_LIMIT: InlineLimit = InlineLimit {
    action: "preview",
    limit: "15 MiB",
    embedded_error: "cannot be previewed remotely",
};

fn data_url_for(
    path: &Path,
    label: &str,
    total: &mut usize,
    old_len: usize,
    max_bytes: usize,
    limit: &InlineLimit,
    cache: &mut HashMap<PathBuf, String>,
) -> Result<String, String> {
    let url = if let Some(cached) = cache.get(path) {
        let next = total.saturating_sub(old_len).saturating_add(cached.len());
        if next > max_bytes {
            return Err(too_large_media(label, path, limit));
        }
        *total = next;
        cached.clone()
    } else {
        let len = std::fs::metadata(path)
            .map_err(|_| format!("This artifact refers to {label}, which is no longer on disk."))?
            .len();
        let mime = content_type(path);
        let encoded_len = 5usize
            .saturating_add(mime.len())
            .saturating_add(8)
            .saturating_add(((len as usize).saturating_add(2) / 3).saturating_mul(4));
        let next = total.saturating_sub(old_len).saturating_add(encoded_len);
        if next > max_bytes {
            return Err(too_large_media(label, path, limit));
        }
        let bytes = std::fs::read(path)
            .map_err(|error| format!("Could not read {label} to {}: {error}", limit.action))?;
        use base64::Engine;
        let encoded = format!(
            "data:{mime};base64,{}",
            base64::engine::general_purpose::STANDARD.encode(bytes)
        );
        let next = total.saturating_sub(old_len).saturating_add(encoded.len());
        if next > max_bytes {
            return Err(too_large_media(label, path, limit));
        }
        *total = next;
        cache.insert(path.to_owned(), encoded.clone());
        encoded
    };
    Ok(url)
}

fn too_large_media(label: &str, path: &Path, limit: &InlineLimit) -> String {
    let mb = std::fs::metadata(path)
        .ok()
        .map(|meta| meta.len() as f64 / MIB as f64);
    match mb {
        Some(mb) if mb >= 0.1 => format!(
            "This artifact's media ({label}, {mb:.1} MiB) is too large to {}; artifacts are limited to {}.",
            limit.action, limit.limit
        ),
        _ => format!(
            "This artifact is too large to {} with its media (limit is {}).",
            limit.action, limit.limit
        ),
    }
}

pub fn for_share(dir: &Path, id: &str, html: &str, max_bytes: usize) -> Result<String, String> {
    self_contain(dir, id, html, max_bytes, &SHARE_LIMIT)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareAsset {
    pub reference: String,
    pub path: PathBuf,
    pub mime: String,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedShare {
    pub html: String,
    pub assets: Vec<ShareAsset>,
}

fn asset_mime(path: &Path) -> String {
    let named = content_type(path);
    if named == "application/octet-stream" {
        sikemux_base::http::mime_of(path)
            .unwrap_or(named)
            .to_owned()
    } else {
        named.to_owned()
    }
}

struct ShareAssetCollector {
    assets: Vec<ShareAsset>,
    by_path: HashMap<PathBuf, String>,
    by_ref: HashSet<String>,
}

impl ShareAssetCollector {
    fn new() -> Self {
        Self {
            assets: Vec::new(),
            by_path: HashMap::new(),
            by_ref: HashSet::new(),
        }
    }

    fn contains_ref(&self, reference: &str) -> bool {
        self.by_ref.contains(reference)
    }

    fn register(
        &mut self,
        reference: String,
        path: PathBuf,
        mime: String,
        label: &str,
    ) -> Result<String, String> {
        if let Some(existing) = self.by_path.get(&path) {
            return Ok(existing.clone());
        }
        let size = std::fs::metadata(&path)
            .map_err(|_| format!("This artifact refers to {label}, which is no longer on disk."))?
            .len();
        self.by_path.insert(path.clone(), reference.clone());
        self.by_ref.insert(reference.clone());
        self.assets.push(ShareAsset {
            reference: reference.clone(),
            path,
            mime,
            size,
        });
        Ok(reference)
    }
}

/// Prepares a kept page for chunked-AEAD sharing by collecting media/blob assets as relative refs.
pub fn prepare_for_share(
    dir: &Path,
    id: &str,
    max_html_bytes: usize,
) -> Result<PreparedShare, String> {
    if !is_page_id(id) {
        return Err("invalid artifact id".into());
    }
    let page_path =
        page_file(dir, id).ok_or_else(|| "that artifact could not be found".to_owned())?;
    let raw = read_raw_html_file(&page_path)
        .map_err(|_| "that artifact could not be found".to_owned())?;

    let mut collected = ShareAssetCollector::new();
    let mut failure: Option<String> = None;

    let blob_root = blobs_dir(dir);
    let page = if raw.contains(BLOB_MARKER) {
        DATA_BLOB
            .replace_all(&raw, |found: &regex::Captures| {
                if failure.is_some() {
                    return found[0].to_owned();
                }
                let mime = found[1].to_owned();
                let hash = &found[2];
                let candidate = blob_root.join(hash);
                let Ok(canon) = sikemux_process::files::real_path(&candidate) else {
                    return found[0].to_owned();
                };
                if !canon.is_file() {
                    return found[0].to_owned();
                }
                let reference = format!("{id}/{BLOBS_FOLDER}/{hash}");
                match collected.register(reference, canon, mime, hash) {
                    Ok(registered) => registered,
                    Err(error) => {
                        failure = Some(error);
                        found[0].to_owned()
                    }
                }
            })
            .into_owned()
    } else {
        raw
    };
    if let Some(error) = failure {
        return Err(error);
    }

    let prefix = format!("{id}/");
    let blobs_prefix = format!("{id}/{BLOBS_FOLDER}/");
    let media_dir = media_folder(dir, id);
    let page = KEPT_MEDIA
        .replace_all(&page, |found: &regex::Captures| {
            if failure.is_some() {
                return found[0].to_owned();
            }
            let (open, reference, close) = (&found[1], &found[2], &found[3]);
            let paired = (open == "(" && close == ")") || (open != "(" && open == close);
            let Some(rel) = reference.strip_prefix(&prefix).filter(|_| paired) else {
                return found[0].to_owned();
            };
            if reference.starts_with(&blobs_prefix) && collected.contains_ref(reference) {
                return found[0].to_owned();
            }
            let Some(path) = safe_under(&media_dir, rel) else {
                failure = Some(format!(
                    "This artifact refers to media ({rel}) that is no longer on disk."
                ));
                return found[0].to_owned();
            };
            let mime = asset_mime(&path);
            match collected.register(reference.to_owned(), path, mime, rel) {
                Ok(registered) => format!("{open}{registered}{close}"),
                Err(error) => {
                    failure = Some(error);
                    found[0].to_owned()
                }
            }
        })
        .into_owned();
    if let Some(error) = failure {
        return Err(error);
    }

    if page.len() > max_html_bytes {
        return Err(format!(
            "This artifact is too large to {} (limit is {}).",
            SHARE_LIMIT.action, SHARE_LIMIT.limit
        ));
    }

    let page = if let Some(folder) = written_in(dir, id) {
        let mut total = page.len();
        let page = inline_local_scripts_and_styles(
            &page,
            &folder,
            &mut total,
            max_html_bytes,
            &SHARE_LIMIT,
        )?;
        let mut local_index = 0usize;
        let page = RESOURCE_TAG
            .replace_all(&page, |found: &regex::Captures| {
                if failure.is_some() {
                    return found[0].to_owned();
                }
                let tag = found[1].to_ascii_lowercase();
                let attrs = &found[2];
                let unshareable = matches!(tag.as_str(), "iframe" | "object" | "embed");
                let rewritten = ATTR.replace_all(attrs, |attr: &regex::Captures| {
                    if failure.is_some() {
                        return attr[0].to_owned();
                    }
                    let name = attr[1].to_ascii_lowercase();
                    let wants = match unshareable {
                        true => matches!(name.as_str(), "src" | "data"),
                        false => matches!(name.as_str(), "src" | "poster"),
                    };
                    if !wants {
                        return attr[0].to_owned();
                    }
                    let value = attr
                        .get(2)
                        .or_else(|| attr.get(3))
                        .map_or("", |m| m.as_str());
                    if collected.contains_ref(value) {
                        return attr[0].to_owned();
                    }
                    let Some(path) = safe_under(&folder, value) else {
                        return attr[0].to_owned();
                    };
                    if unshareable {
                        failure = Some(format!(
                            "This artifact loads local file {value}, which {}.",
                            SHARE_LIMIT.embedded_error
                        ));
                        return attr[0].to_owned();
                    }
                    let file_name = path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .map(|name| {
                            name.chars()
                                .map(|ch| {
                                    if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
                                        ch
                                    } else {
                                        '_'
                                    }
                                })
                                .collect::<String>()
                        })
                        .filter(|name| !name.is_empty())
                        .unwrap_or_else(|| "asset".to_owned());
                    let next_ref = format!("{id}/local/{local_index}-{file_name}");
                    local_index += 1;
                    let mime = asset_mime(&path);
                    match collected.register(next_ref, path, mime, value) {
                        Ok(registered) => format!("{}=\"{registered}\"", &attr[1]),
                        Err(error) => {
                            failure = Some(error);
                            attr[0].to_owned()
                        }
                    }
                });
                format!("<{}{}>", &found[1], rewritten)
            })
            .into_owned();
        if let Some(error) = failure {
            return Err(error);
        }
        page
    } else {
        page
    };

    if page.len() > max_html_bytes {
        return Err(format!(
            "This artifact is too large to {} (limit is {}).",
            SHARE_LIMIT.action, SHARE_LIMIT.limit
        ));
    }

    Ok(PreparedShare {
        html: page,
        assets: collected.assets,
    })
}

pub fn for_standalone(
    dir: &Path,
    id: &str,
    html: &str,
    max_bytes: usize,
) -> Result<String, String> {
    self_contain(dir, id, html, max_bytes, &STANDALONE_LIMIT)
}

pub(crate) fn inline_local_scripts_and_styles(
    html: &str,
    folder: &Path,
    total: &mut usize,
    max_bytes: usize,
    limit: &InlineLimit,
) -> Result<String, String> {
    let mut failure: Option<String> = None;
    let page = SCRIPT_SRC
        .replace_all(html, |found: &regex::Captures| {
            if failure.is_some() {
                return found[0].to_owned();
            }
            let src = found
                .get(2)
                .or_else(|| found.get(3))
                .map_or("", |m| m.as_str());
            let Some(path) = safe_under(folder, src) else {
                return found[0].to_owned();
            };
            let len = match std::fs::metadata(&path) {
                Ok(meta) => meta.len() as usize,
                Err(_) => return found[0].to_owned(),
            };
            if total.saturating_sub(found[0].len()).saturating_add(len) > max_bytes {
                failure = Some(too_large_media(src, &path, limit));
                return found[0].to_owned();
            }
            let text = match std::fs::read_to_string(&path) {
                Ok(text) => CLOSING_SCRIPT.replace_all(&text, r"<\/script").into_owned(),
                Err(error) => {
                    failure = Some(format!("Could not read {src} to {}: {error}", limit.action));
                    return found[0].to_owned();
                }
            };
            let attrs = format!("{}{}", found[1].trim_end(), &found[4]);
            let replaced = format!("<script{attrs}>{text}</script>");
            let next = total
                .saturating_sub(found[0].len())
                .saturating_add(replaced.len());
            if next > max_bytes {
                failure = Some(too_large_media(src, &path, limit));
                return found[0].to_owned();
            }
            *total = next;
            replaced
        })
        .into_owned();
    if let Some(error) = failure {
        return Err(error);
    }

    let page = LINK_TAG
        .replace_all(&page, |found: &regex::Captures| {
            if failure.is_some() {
                return found[0].to_owned();
            }
            let attrs = &found[1];
            let mut is_stylesheet = false;
            let mut href = None;
            for attr in ATTR.captures_iter(attrs) {
                let name = attr[1].to_ascii_lowercase();
                let value = attr
                    .get(2)
                    .or_else(|| attr.get(3))
                    .map_or("", |m| m.as_str());
                if name == "rel"
                    && value
                        .split_whitespace()
                        .any(|part| part.eq_ignore_ascii_case("stylesheet"))
                {
                    is_stylesheet = true;
                } else if name == "href" {
                    href = Some(value.to_owned());
                }
            }
            let Some(href) = href.filter(|_| is_stylesheet) else {
                return found[0].to_owned();
            };
            let Some(path) = safe_under(folder, &href) else {
                return found[0].to_owned();
            };
            let len = match std::fs::metadata(&path) {
                Ok(meta) => meta.len() as usize,
                Err(_) => return found[0].to_owned(),
            };
            if total.saturating_sub(found[0].len()).saturating_add(len) > max_bytes {
                failure = Some(too_large_media(&href, &path, limit));
                return found[0].to_owned();
            }
            let text = match std::fs::read_to_string(&path) {
                Ok(text) => CLOSING_STYLE.replace_all(&text, r"<\/style").into_owned(),
                Err(error) => {
                    failure = Some(format!(
                        "Could not read {href} to {}: {error}",
                        limit.action
                    ));
                    return found[0].to_owned();
                }
            };
            let replaced = format!("<style>{text}</style>");
            let next = total
                .saturating_sub(found[0].len())
                .saturating_add(replaced.len());
            if next > max_bytes {
                failure = Some(too_large_media(&href, &path, limit));
                return found[0].to_owned();
            }
            *total = next;
            replaced
        })
        .into_owned();
    if let Some(error) = failure {
        return Err(error);
    }
    Ok(page)
}

fn self_contain(
    dir: &Path,
    id: &str,
    html: &str,
    max_bytes: usize,
    limit: &InlineLimit,
) -> Result<String, String> {
    if html.len() > max_bytes {
        return Err(format!(
            "This artifact is too large to {} (limit is {}).",
            limit.action, limit.limit
        ));
    }
    let mut total = html.len();
    let mut cache: HashMap<PathBuf, String> = HashMap::new();
    let mut failure: Option<String> = None;

    let prefix = format!("{id}/");
    let media_dir = media_folder(dir, id);
    let page = KEPT_MEDIA
        .replace_all(html, |found: &regex::Captures| {
            if failure.is_some() {
                return found[0].to_owned();
            }
            let (open, reference, close) = (&found[1], &found[2], &found[3]);
            let paired = (open == "(" && close == ")") || (open != "(" && open == close);
            let Some(rel) = reference.strip_prefix(&prefix).filter(|_| paired) else {
                return found[0].to_owned();
            };
            let Some(path) = safe_under(&media_dir, rel) else {
                failure = Some(format!(
                    "This artifact refers to media ({rel}) that is no longer on disk."
                ));
                return found[0].to_owned();
            };
            match data_url_for(
                &path,
                rel,
                &mut total,
                reference.len(),
                max_bytes,
                limit,
                &mut cache,
            ) {
                Ok(data) => format!("{open}{data}{close}"),
                Err(error) => {
                    failure = Some(error);
                    found[0].to_owned()
                }
            }
        })
        .into_owned();
    if let Some(error) = failure {
        return Err(error);
    }

    let Some(folder) = written_in(dir, id) else {
        return Ok(page);
    };

    let page = inline_local_scripts_and_styles(&page, &folder, &mut total, max_bytes, limit)?;

    let page = RESOURCE_TAG
        .replace_all(&page, |found: &regex::Captures| {
            if failure.is_some() {
                return found[0].to_owned();
            }
            let tag = found[1].to_ascii_lowercase();
            let attrs = &found[2];
            let unshareable = matches!(tag.as_str(), "iframe" | "object" | "embed");
            let rewritten = ATTR.replace_all(attrs, |attr: &regex::Captures| {
                if failure.is_some() {
                    return attr[0].to_owned();
                }
                let name = attr[1].to_ascii_lowercase();
                let wants = match unshareable {
                    true => matches!(name.as_str(), "src" | "data"),
                    false => matches!(name.as_str(), "src" | "poster"),
                };
                if !wants {
                    return attr[0].to_owned();
                }
                let value = attr
                    .get(2)
                    .or_else(|| attr.get(3))
                    .map_or("", |m| m.as_str());
                let Some(path) = safe_under(&folder, value) else {
                    return attr[0].to_owned();
                };
                if unshareable {
                    failure = Some(format!(
                        "This artifact loads local file {value}, which {}.",
                        limit.embedded_error
                    ));
                    return attr[0].to_owned();
                }
                match data_url_for(
                    &path,
                    value,
                    &mut total,
                    value.len(),
                    max_bytes,
                    limit,
                    &mut cache,
                ) {
                    Ok(data) => format!("{}=\"{data}\"", &attr[1]),
                    Err(error) => {
                        failure = Some(error);
                        attr[0].to_owned()
                    }
                }
            });
            format!("<{}{rewritten}>", &found[1])
        })
        .into_owned();
    if let Some(error) = failure {
        return Err(error);
    }
    if page.len() > max_bytes {
        return Err(format!(
            "This artifact is too large to {} (limit is {}).",
            limit.action, limit.limit
        ));
    }
    Ok(page)
}
