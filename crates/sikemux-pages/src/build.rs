use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use sha2::{Digest, Sha256};
use sikemux_base::text::one_line;

use crate::html::{escape_text, insert_head, prepare, title};
use crate::storage::{
    compressed_file, media_folder, page_file, read_html, remove_page_files, source_file,
    write_compressed_html, written_in_file,
};
use crate::{PageRef, MAX_PAGE_BYTES, MAX_TITLE_CHARS, MIB};

const MAX_SOURCE_BYTES: u64 = 2 * MIB;
const MAX_IMAGE_BYTES: u64 = 10 * MIB;
const MAX_INLINE_IMAGE_BYTES: u64 = 2 * MIB;
const MAX_INLINE_TOTAL_BYTES: usize = 8 * MIB as usize;

/// A local path contains no `:` scheme separator, except after a Windows drive letter.
const DRIVE: &str = if cfg!(windows) {
    r"(?:[A-Za-z]:[\\/])?"
} else {
    ""
};

static LOCAL_FILE: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(clippy::expect_used, reason = "the pattern is a constant")]
    Regex::new(&format!(
        r#"(["'(])\s*((?:(?i:file://(?:localhost)?)(?:/[A-Za-z]:[\\/])?|{DRIVE})[^"'()<>\s:]+?\.(?i:png|jpe?g|gif|webp|avif|svg|bmp|ico|woff2?|ttf|otf|mp4|m4v|webm|mov|mp3|m4a|wav|ogg|oga|opus|flac|aac))\s*(["')])"#,
    ))
    .expect("local file pattern")
});

/// An asset reference that [`build_report`] replaced with an inline `data:` URI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlinedAsset {
    pub reference: String,
    pub data_prefix: String,
    pub data_len: usize,
}

/// Built page HTML together with metadata about assets inlined during the build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuiltPage {
    pub html: String,
    pub inlined_assets: Vec<InlinedAsset>,
}

/// Reads a page, inlining local images/fonts and copying videos/audio into `media` when given.
pub fn build(
    source: &Path,
    media: Option<&Path>,
    allowed_roots: Option<&[&Path]>,
) -> Result<String, String> {
    build_report(source, media, allowed_roots).map(|built| built.html)
}

/// Like [`build`], also returning the original references of inlined `data:` assets so preview
/// diagnostics can name the exact source file if an asset fails to load or decode.
pub fn build_report(
    source: &Path,
    media: Option<&Path>,
    allowed_roots: Option<&[&Path]>,
) -> Result<BuiltPage, String> {
    let canonical_roots: Option<Vec<PathBuf>> = allowed_roots.map(|roots| {
        roots
            .iter()
            .filter_map(|root| sikemux_process::files::real_path(root).ok())
            .collect()
    });
    if let Some(roots) = &canonical_roots {
        let canon_source = sikemux_process::files::real_path(source)
            .map_err(|_| format!("{} does not exist", source.display()))?;
        if !roots.iter().any(|root| canon_source.starts_with(root)) {
            return Err(format!(
                "{} is outside the allowed folder",
                source.display()
            ));
        }
    }
    let size = std::fs::metadata(source)
        .map_err(|_| format!("{} does not exist", source.display()))?
        .len();
    if size > MAX_SOURCE_BYTES {
        return Err(format!(
            "{} is {:.1} MiB; a page can be at most 2 MiB before its pictures are inlined",
            source.display(),
            size as f64 / MIB as f64
        ));
    }
    let raw = std::fs::read_to_string(source)
        .map_err(|_| format!("{} is not UTF-8 text", source.display()))?;
    let html = if is_markdown_source(source) {
        crate::markdown_page::render(&raw)
    } else {
        raw
    };
    let folder = source.parent().unwrap_or(Path::new("/"));
    let mut inlined = HashMap::<String, String>::new();
    let mut inlined_assets = Vec::new();
    let mut inlined_bytes = 0usize;
    let mut missing = Vec::new();
    let mut failure = None;
    let page = LOCAL_FILE.replace_all(&html, |found: &regex::Captures| {
        let (open, reference, close) = (&found[1], &found[2], &found[3]);
        let paired = (open == "(" && close == ")") || (open != "(" && open == close);
        if !paired || reference.starts_with("//") {
            return found[0].to_owned();
        }
        if let Some(data) = inlined.get(reference) {
            return format!("{open}{data}{close}");
        }
        let path = resolve(folder, reference);
        if let Some(roots) = &canonical_roots {
            match sikemux_process::files::real_path(&path) {
                Ok(canon) if !roots.iter().any(|root| canon.starts_with(root)) => {
                    failure.get_or_insert_with(|| {
                        format!("{reference} is outside the allowed folder")
                    });
                    return found[0].to_owned();
                }
                Ok(_) => {}
                Err(_) => {
                    missing.push(reference.to_owned());
                    return found[0].to_owned();
                }
            }
        }
        let read = if is_media(&path) {
            match media {
                Some(media) => copy_media(&path, media, inlined.len()),
                None => return found[0].to_owned(),
            }
        } else if let Some(media) = media.filter(|_| should_keep_external(&path, inlined_bytes)) {
            copy_media(&path, media, inlined.len())
        } else {
            image_data(&path)
        };
        match read {
            Ok(Some(data)) => {
                if data.starts_with("data:") {
                    inlined_bytes = inlined_bytes.saturating_add(data.len());
                    inlined_assets.push(InlinedAsset {
                        reference: reference.to_owned(),
                        data_prefix: data.chars().take(64).collect(),
                        data_len: data.len(),
                    });
                }
                inlined.insert(reference.to_owned(), data.clone());
                format!("{open}{data}{close}")
            }
            Ok(None) => {
                missing.push(reference.to_owned());
                found[0].to_owned()
            }
            Err(error) => {
                failure.get_or_insert(error);
                found[0].to_owned()
            }
        }
    });
    if let Some(error) = failure {
        return Err(error);
    }
    if !missing.is_empty() {
        missing.sort();
        missing.dedup();
        return Err(format!(
            "these files could not be read: {}. Use paths to existing images or fonts, relative to the page or absolute, or remove them",
            missing.join(", ")
        ));
    }
    let page = prepare(&page);
    if page.len() > MAX_PAGE_BYTES {
        return Err(format!(
            "with its pictures and fonts inlined the page is {:.1} MiB; the limit is 15 MiB. Each mention of a file inlines it again, so name a big picture once, and use smaller pictures and fonts",
            page.len() as f64 / MIB as f64
        ));
    }
    Ok(BuiltPage {
        html: page,
        inlined_assets,
    })
}

/// Builds a self-contained HTML preview page for cross-host transfer: enforces `allowed_roots`,
/// renders Markdown, inlines local images/fonts, and inlines relative `<script src>` /
/// `<link rel="stylesheet">` assets when the source folder is a non-broad directory inside
/// `allowed_roots`.
pub fn build_preview(source: &Path, allowed_roots: &[&Path]) -> Result<String, String> {
    let page = build(source, None, Some(allowed_roots))?;
    let canonical_roots: Vec<PathBuf> = allowed_roots
        .iter()
        .filter_map(|root| sikemux_process::files::real_path(root).ok())
        .collect();
    let Some(folder) = source
        .parent()
        .and_then(|parent| sikemux_process::files::real_path(parent).ok())
        .filter(|folder| !is_broad_folder(folder))
        .filter(|folder| canonical_roots.iter().any(|root| folder.starts_with(root)))
    else {
        return Ok(page);
    };
    let mut total = page.len();
    crate::share::inline_local_scripts_and_styles(
        &page,
        &folder,
        &mut total,
        MAX_PAGE_BYTES,
        &crate::share::PREVIEW_LIMIT,
    )
}

/// Reads an already-built preview page transferred from another host, enforcing path containment,
/// UTF-8 text, and the 15 MiB page budget without re-inlining local assets or re-rendering Markdown.
pub fn read_prebuilt(source: &Path, allowed_roots: &[&Path]) -> Result<String, String> {
    let canonical_roots: Vec<PathBuf> = allowed_roots
        .iter()
        .filter_map(|root| sikemux_process::files::real_path(root).ok())
        .collect();
    let canon_source = sikemux_process::files::real_path(source)
        .map_err(|_| format!("{} does not exist", source.display()))?;
    if !canonical_roots
        .iter()
        .any(|root| canon_source.starts_with(root))
    {
        return Err(format!(
            "{} is outside the allowed folder",
            source.display()
        ));
    }
    let size = std::fs::metadata(&canon_source)
        .map_err(|_| format!("{} does not exist", source.display()))?
        .len();
    if size > MAX_PAGE_BYTES as u64 {
        return Err(format!(
            "with its pictures and fonts inlined the page is {:.1} MiB; the limit is 15 MiB",
            size as f64 / MIB as f64
        ));
    }
    let page = std::fs::read_to_string(&canon_source)
        .map_err(|_| format!("{} is not UTF-8 text", source.display()))?;
    if page.len() > MAX_PAGE_BYTES {
        return Err(format!(
            "with its pictures and fonts inlined the page is {:.1} MiB; the limit is 15 MiB",
            page.len() as f64 / MIB as f64
        ));
    }
    Ok(page)
}

pub fn allowed_local_roots(
    project: &str,
    agent_id: Option<&str>,
    include_temp: bool,
) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if !project.is_empty() {
        let project_path = PathBuf::from(project);
        if let Ok(real) = sikemux_process::files::real_path(&project_path) {
            if let Some(repo) = sikemux_process::files::repo_root(&real) {
                if let Ok(real_repo) = sikemux_process::files::real_path(repo) {
                    let fonts = real_repo.join("helpers/notch/Fonts");
                    if fonts.is_dir() {
                        roots.push(fonts);
                    }
                    roots.push(real_repo);
                }
            }
            let fonts = real.join("helpers/notch/Fonts");
            if fonts.is_dir() && !roots.contains(&fonts) {
                roots.push(fonts);
            }
            if !roots.contains(&real) {
                roots.push(real);
            }
        }
    }
    if include_temp {
        for temp in sikemux_process::files::temp_roots_for(agent_id) {
            if !roots.contains(&temp) {
                roots.push(temp);
            }
        }
    }
    roots
}

pub fn allowed_page_roots(project: &str, agent_id: Option<&str>, source: &Path) -> Vec<PathBuf> {
    let temp_roots = sikemux_process::files::temp_roots_for(agent_id);
    allowed_page_roots_with(project, source, &temp_roots)
}

pub fn allowed_page_roots_with(
    project: &str,
    source: &Path,
    temp_roots: &[PathBuf],
) -> Vec<PathBuf> {
    let mut roots = allowed_local_roots(project, None, false);
    if let Ok(real_source) = sikemux_process::files::real_path(source) {
        if temp_roots.iter().any(|temp| real_source.starts_with(temp)) {
            if let Some(parent) = real_source.parent() {
                let parent = parent.to_path_buf();
                if !roots.contains(&parent) {
                    roots.push(parent);
                }
            }
        }
    }
    roots
}

/// Whether `folder` gathers files from anywhere: home or above it, a folder such as Downloads,
/// or a temporary folder's root.
pub fn is_broad_folder(folder: &Path) -> bool {
    let Some(home) = std::env::var("HOME")
        .ok()
        .and_then(|home| sikemux_process::files::real_path(&home).ok())
    else {
        return true;
    };
    let temporary = sikemux_process::files::temp_roots_for(None);
    folder.parent().is_none()
        || home.starts_with(folder)
        || CATCH_ALL_FOLDERS
            .iter()
            .any(|name| home.join(name) == folder)
        || TEMPORARY_FOLDERS
            .iter()
            .any(|path| Path::new(path) == folder)
        || temporary.iter().any(|temp| temp == folder)
}

const CATCH_ALL_FOLDERS: &[&str] = &[
    "Desktop",
    "Documents",
    "Downloads",
    "Library",
    "Movies",
    "Music",
    "Pictures",
    "Public",
];
const TEMPORARY_FOLDERS: &[&str] = &["/tmp", "/private/tmp", "/private/var/folders"];

fn resolve(folder: &Path, reference: &str) -> PathBuf {
    if reference
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file://"))
    {
        if let Ok(parsed) = url::Url::parse(reference) {
            if let Ok(path) = parsed.to_file_path() {
                return path;
            }
        }
    }
    folder.join(sikemux_process::paths::expand_home(reference))
}

fn is_media(path: &Path) -> bool {
    let kind = content_type(path);
    kind.starts_with("video/") || kind.starts_with("audio/")
}

fn should_keep_external(path: &Path, inlined_bytes: usize) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    let len = metadata.len();
    if len > MAX_INLINE_IMAGE_BYTES {
        return true;
    }
    let estimated_b64 = ((len as usize).saturating_add(2) / 3).saturating_mul(4);
    inlined_bytes.saturating_add(estimated_b64) > MAX_INLINE_TOTAL_BYTES
}

fn copy_media(path: &Path, media: &Path, index: usize) -> Result<Option<String>, String> {
    if !path.is_file() {
        return Ok(None);
    }
    let name = path.file_name().map_or_else(String::new, |name| {
        name.to_string_lossy()
            .replace(['"', '\'', '(', ')', ' ', '#', '?', '%'], "-")
    });
    let name = format!("{index}-{name}");
    std::fs::create_dir_all(media).map_err(|error| format!("could not keep the page: {error}"))?;
    std::fs::copy(path, media.join(&name))
        .map_err(|error| format!("{}: {error}", path.display()))?;
    let folder = media
        .file_name()
        .map(|folder| folder.to_string_lossy())
        .unwrap_or_default();
    Ok(Some(format!("{folder}/{name}")))
}

fn image_data(path: &Path) -> Result<Option<String>, String> {
    let Ok(metadata) = std::fs::metadata(path) else {
        return Ok(None);
    };
    if !metadata.is_file() {
        return Ok(None);
    }
    if metadata.len() > MAX_IMAGE_BYTES {
        return Err(format!(
            "{} is {:.1} MiB; each picture or font can be at most 10 MiB",
            path.display(),
            metadata.len() as f64 / MIB as f64
        ));
    }
    let bytes = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    use base64::Engine;
    Ok(Some(format!(
        "data:{};base64,{}",
        content_type(path),
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )))
}

pub(crate) fn content_type(path: &Path) -> &'static str {
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        _ => sikemux_base::http::content_type(path),
    }
}

pub fn is_markdown_source(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"))
}

pub fn publish(dir: &Path, source: &Path, title: &str) -> Result<PageRef, String> {
    let title: String = one_line(title).chars().take(MAX_TITLE_CHARS).collect();
    if title.is_empty() {
        return Err("title must be nonempty".into());
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    if let Err(error) = keep(dir, &id, source, &title, false) {
        let _ = std::fs::remove_dir_all(media_folder(dir, &id));
        return Err(error);
    }
    Ok(PageRef { id, title })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverwriteResult {
    pub title: String,
    pub changed: bool,
    pub archived_id: Option<String>,
}

/// Replaces kept page `id` from `source`, updating its stored `.source` path and media folder.
/// Returns `(resolved_title, changed)`.
pub fn overwrite(
    dir: &Path,
    id: &str,
    source: &Path,
    title_override: Option<&str>,
) -> Result<(String, bool), String> {
    let result = replace_page(dir, id, source, None, title_override, false)?;
    Ok((result.title, result.changed))
}

/// Replaces kept page `id` from `source`, archiving the previous snapshot under a fresh page id
/// whenever rendered HTML or media actually changed.
pub fn overwrite_versioned(
    dir: &Path,
    id: &str,
    source: &Path,
    fallback_title: Option<&str>,
    title_override: Option<&str>,
) -> Result<OverwriteResult, String> {
    replace_page(dir, id, source, fallback_title, title_override, true)
}

pub fn refresh(dir: &Path, id: &str) -> Result<bool, String> {
    let Some(source) = (std::fs::read_to_string(source_file(dir, id)).ok())
        .map(PathBuf::from)
        .filter(|source| source.is_file())
    else {
        return Ok(false);
    };
    let (_, changed) = overwrite(dir, id, &source, None)?;
    Ok(changed)
}

/// Refreshes kept page `id` from its recorded `.source` file, archiving the previous snapshot
/// under a fresh page id when rendered HTML or media changed.
pub fn refresh_versioned(
    dir: &Path,
    id: &str,
    fallback_title: Option<&str>,
) -> Result<OverwriteResult, String> {
    let Some(source) = (std::fs::read_to_string(source_file(dir, id)).ok())
        .map(PathBuf::from)
        .filter(|source| source.is_file())
    else {
        let resolved_title = fallback_title
            .map(one_line)
            .map(|t| t.chars().take(MAX_TITLE_CHARS).collect::<String>())
            .filter(|t| !t.is_empty())
            .or_else(|| title(dir, id))
            .unwrap_or_else(|| "Page".to_owned());
        return Ok(OverwriteResult {
            title: resolved_title,
            changed: false,
            archived_id: None,
        });
    };
    replace_page(dir, id, &source, fallback_title, None, true)
}

fn replace_page(
    dir: &Path,
    id: &str,
    source: &Path,
    fallback_title: Option<&str>,
    title_override: Option<&str>,
    archive_previous: bool,
) -> Result<OverwriteResult, String> {
    let normalized_override = title_override
        .map(one_line)
        .map(|t| t.chars().take(MAX_TITLE_CHARS).collect::<String>())
        .filter(|t| !t.is_empty());
    let normalized_fallback = fallback_title
        .map(one_line)
        .map(|t| t.chars().take(MAX_TITLE_CHARS).collect::<String>())
        .filter(|t| !t.is_empty());
    let force_title = normalized_override.is_some();
    let resolved_title = normalized_override
        .or(normalized_fallback)
        .or_else(|| title(dir, id))
        .unwrap_or_else(|| "Page".to_owned());

    let staging_root = dir.join(format!(".staging-{id}-{}", uuid::Uuid::new_v4().simple()));
    let staging_media = staging_root.join(id);
    let mut page = match build(source, Some(&staging_media), None) {
        Ok(page) => page,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&staging_root);
            return Err(error);
        }
    };
    if force_title {
        page = replace_title(&page, &resolved_title);
    } else if !page.to_ascii_lowercase().contains("<title") {
        page = insert_head(
            &page,
            &format!("<title>{}</title>", escape_text(&resolved_title)),
        );
    }

    let was = kept_as(dir, id);
    let next = staged_as(&page, &staging_media);
    let failed = |error: std::io::Error| format!("could not keep the page: {error}");

    if next == was {
        let _ = std::fs::remove_dir_all(&staging_root);
        let written_in = source.parent().unwrap_or(source);
        let _ = std::fs::write(
            written_in_file(dir, id),
            written_in.to_string_lossy().as_bytes(),
        );
        let _ = std::fs::write(source_file(dir, id), source.to_string_lossy().as_bytes());
        return Ok(OverwriteResult {
            title: resolved_title,
            changed: false,
            archived_id: None,
        });
    }

    let target_media = media_folder(dir, id);
    let archived_id = if archive_previous && page_file(dir, id).is_some() {
        Some(archive_snapshot(dir, id).inspect_err(|_| {
            let _ = std::fs::remove_dir_all(&staging_root);
        })?)
    } else {
        None
    };

    let mut moved_old_media = false;
    if let Some(archive_id) = archived_id.as_deref() {
        if target_media.is_dir() {
            let archive_media = media_folder(dir, archive_id);
            if let Err(error) = std::fs::rename(&target_media, &archive_media) {
                remove_page_files(dir, archive_id);
                let _ = std::fs::remove_dir_all(&staging_root);
                return Err(failed(error));
            }
            moved_old_media = true;
        }
    } else if target_media.exists() {
        let _ = std::fs::remove_dir_all(&target_media);
    }

    let rollback = |dir: &Path, archived_id: Option<&str>, moved_old_media: bool| {
        if let Some(archive_id) = archived_id {
            if moved_old_media {
                let archive_media = media_folder(dir, archive_id);
                if archive_media.is_dir() {
                    let _ = std::fs::remove_dir_all(media_folder(dir, id));
                    let _ = std::fs::rename(&archive_media, media_folder(dir, id));
                }
            }
            remove_page_files(dir, archive_id);
        }
    };

    if staging_media.is_dir() {
        if let Some(parent) = target_media.parent() {
            if let Err(error) = std::fs::create_dir_all(parent) {
                rollback(dir, archived_id.as_deref(), moved_old_media);
                let _ = std::fs::remove_dir_all(&staging_root);
                return Err(failed(error));
            }
        }
        if let Err(error) = std::fs::rename(&staging_media, &target_media) {
            rollback(dir, archived_id.as_deref(), moved_old_media);
            let _ = std::fs::remove_dir_all(&staging_root);
            return Err(failed(error));
        }
    }
    let _ = std::fs::remove_dir_all(&staging_root);

    if let Err(error) = write_compressed_html(dir, id, &page) {
        rollback(dir, archived_id.as_deref(), moved_old_media);
        return Err(failed(error));
    }
    let written_in = source.parent().unwrap_or(source);
    std::fs::write(
        written_in_file(dir, id),
        written_in.to_string_lossy().as_bytes(),
    )
    .map_err(failed)?;
    std::fs::write(source_file(dir, id), source.to_string_lossy().as_bytes()).map_err(failed)?;

    Ok(OverwriteResult {
        title: resolved_title,
        changed: true,
        archived_id,
    })
}

fn archive_snapshot(dir: &Path, id: &str) -> Result<String, String> {
    let archive_id = uuid::Uuid::new_v4().simple().to_string();
    let failed =
        |error: std::io::Error| format!("could not archive previous page version: {error}");
    if media_folder(dir, id).is_dir() {
        let html = read_html(dir, id).map_err(failed)?;
        let rewritten = html.replace(&format!("{id}/"), &format!("{archive_id}/"));
        if let Err(error) = write_compressed_html(dir, &archive_id, &rewritten) {
            remove_page_files(dir, &archive_id);
            return Err(failed(error));
        }
    } else if let Err(error) =
        std::fs::copy(compressed_file(dir, id), compressed_file(dir, &archive_id))
    {
        remove_page_files(dir, &archive_id);
        return Err(failed(error));
    }
    for (from, to) in [
        (written_in_file(dir, id), written_in_file(dir, &archive_id)),
        (source_file(dir, id), source_file(dir, &archive_id)),
        (
            dir.join(format!("{id}.jpg")),
            dir.join(format!("{archive_id}.jpg")),
        ),
    ] {
        if from.is_file() {
            let _ = std::fs::copy(from, to);
        }
    }
    Ok(archive_id)
}

#[derive(PartialEq, Eq)]
struct KeptFingerprint {
    html: Option<[u8; 32]>,
    media: Vec<(String, [u8; 32])>,
}

fn staged_as(html: &str, media_dir: &Path) -> KeptFingerprint {
    let mut h = Sha256::new();
    h.update(html.as_bytes());
    let mut media = Vec::new();
    collect_media_hashes(media_dir, media_dir, &mut media);
    media.sort_by(|a, b| a.0.cmp(&b.0));
    KeptFingerprint {
        html: Some(h.finalize().into()),
        media,
    }
}

fn kept_as(dir: &Path, id: &str) -> KeptFingerprint {
    let html = read_html(dir, id).ok().map(|html| {
        let mut h = Sha256::new();
        h.update(html.as_bytes());
        h.finalize().into()
    });
    let mut media = Vec::new();
    let media_dir = media_folder(dir, id);
    collect_media_hashes(&media_dir, &media_dir, &mut media);
    media.sort_by(|a, b| a.0.cmp(&b.0));
    KeptFingerprint { html, media }
}

fn collect_media_hashes(root: &Path, current: &Path, out: &mut Vec<(String, [u8; 32])>) {
    let Ok(entries) = std::fs::read_dir(current) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_media_hashes(root, &path, out);
        } else if path.is_file() {
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            let mut h = Sha256::new();
            h.update(&bytes);
            out.push((rel.to_string_lossy().into_owned(), h.finalize().into()));
        }
    }
}

fn replace_title(html: &str, title: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let tag = format!("<title>{}</title>", escape_text(title));
    if let Some(start) = lower.find("<title") {
        if let Some(close_rel) = lower.get(start..).and_then(|rest| rest.find("</title>")) {
            let end = start + close_rel + "</title>".len();
            if let (Some(before), Some(after)) = (html.get(..start), html.get(end..)) {
                return format!("{before}{tag}{after}");
            }
        }
    }
    insert_head(html, &tag)
}

fn keep(dir: &Path, id: &str, source: &Path, title: &str, force_title: bool) -> Result<(), String> {
    let staging_root = dir.join(format!(".staging-{id}-{}", uuid::Uuid::new_v4().simple()));
    let staging_media = staging_root.join(id);
    let built = build(source, Some(&staging_media), None);
    let mut page = match built {
        Ok(page) => page,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&staging_root);
            return Err(error);
        }
    };
    if force_title {
        page = replace_title(&page, title);
    } else if !page.to_ascii_lowercase().contains("<title") {
        page = insert_head(&page, &format!("<title>{}</title>", escape_text(title)));
    }
    let failed = |error: std::io::Error| format!("could not keep the page: {error}");
    let target_media = media_folder(dir, id);
    if staging_media.is_dir() {
        if target_media.exists() {
            let _ = std::fs::remove_dir_all(&target_media);
        }
        if let Some(parent) = target_media.parent() {
            std::fs::create_dir_all(parent).map_err(failed)?;
        }
        std::fs::rename(&staging_media, &target_media).map_err(|error| {
            let _ = std::fs::remove_dir_all(&staging_root);
            failed(error)
        })?;
    } else if target_media.exists() {
        let _ = std::fs::remove_dir_all(&target_media);
    }
    let _ = std::fs::remove_dir_all(&staging_root);
    write_compressed_html(dir, id, &page).map_err(failed)?;
    let written_in = source.parent().unwrap_or(source);
    std::fs::write(
        written_in_file(dir, id),
        written_in.to_string_lossy().as_bytes(),
    )
    .map_err(failed)?;
    std::fs::write(source_file(dir, id), source.to_string_lossy().as_bytes()).map_err(failed)
}
