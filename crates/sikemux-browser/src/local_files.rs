//! Shows a local file or folder in a tab without letting tabs load `file://`.
//! Each folder gets its own loopback server that answers only under a random
//! first path segment, so other pages and processes cannot guess its address.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use sikemux_process::sync::Locked;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use url::Url;

use sikemux_base::http::{content_type, parse_range, percent_decode};

/// How many files and folders may be shown at once. Shares no tab shows are let go first.
const MAX_SHARES: usize = 64;
const MAX_REQUEST_HEAD: usize = 16 * 1024;

/// Whether the app is dark, which a Markdown write-up with no theme of its own is served in.
static DARK_PAGES: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_dark_pages(dark: bool) {
    DARK_PAGES.store(dark, Ordering::Relaxed);
}

pub(crate) fn dark_pages() -> bool {
    DARK_PAGES.load(Ordering::Relaxed)
}

/// An in-memory page served over loopback until dropped.
pub struct TemporaryPage {
    url: String,
    _stop: tokio::sync::oneshot::Sender<()>,
}

impl TemporaryPage {
    pub fn url(&self) -> &str {
        &self.url
    }
}

#[derive(Default)]
pub struct LocalFiles {
    shares: Mutex<HashMap<PathBuf, Share>>,
}

struct Share {
    root: PathBuf,
    port: u16,
    token: String,
    media: Option<(String, PathBuf)>,
    written_in: Option<PathBuf>,
    /// Dropping it stops the share's server.
    _stop: tokio::sync::oneshot::Sender<()>,
}

impl LocalFiles {
    /// A loopback address that shows `path`, a file or a folder's `index.html`.
    pub fn url_for(&self, path: &Path) -> Result<String, String> {
        self.page_url(path, None, None)
    }

    /// Like [`Self::url_for`], with the files in `media` served under that folder's name
    /// beside `path`, as a kept page names its videos and sounds, and any other address the
    /// page asks for served from `written_in`, the folder the agent wrote it in.
    pub fn page_url(
        &self,
        path: &Path,
        media: Option<&Path>,
        written_in: Option<&Path>,
    ) -> Result<String, String> {
        self.page_url_within(path, None, media, written_in)
    }

    pub fn page_url_within(
        &self,
        path: &Path,
        allowed_roots: Option<&[PathBuf]>,
        media: Option<&Path>,
        written_in: Option<&Path>,
    ) -> Result<String, String> {
        let resolved = resolve_page_file(path, allowed_roots, media, written_in)?;
        let (port, token) = self.share(
            &resolved.root,
            resolved.only,
            resolved.media,
            resolved.written_in,
        )?;
        share_url(port, &token, &resolved.name)
    }

    /// Serves a local file over an ephemeral loopback listener until the returned
    /// [`TemporaryPage`] is dropped, without consuming a persistent share slot.
    pub fn temporary_page_file(
        &self,
        path: &Path,
        media: Option<&Path>,
        written_in: Option<&Path>,
    ) -> Result<TemporaryPage, String> {
        let resolved = resolve_page_file(path, None, media, written_in)?;
        let listener =
            std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|error| error.to_string())?;
        listener
            .set_nonblocking(true)
            .map_err(|error| error.to_string())?;
        let port = listener
            .local_addr()
            .map_err(|error| error.to_string())?
            .port();
        let token = uuid::Uuid::new_v4().simple().to_string();
        let folder = Folder {
            root: resolved.root,
            only: resolved.only,
            memory: None,
            media: resolved.media,
            written_in: resolved.written_in,
            token: token.clone(),
            port,
        };
        let (stop, stopped) = tokio::sync::oneshot::channel();
        crate::spawn(async move {
            let Ok(listener) = TcpListener::from_std(listener) else {
                return;
            };
            let serving = tokio::spawn(folder.serve(listener));
            let _ = stopped.await;
            serving.abort();
        });
        let url = share_url(port, &token, &resolved.name)?;
        Ok(TemporaryPage { url, _stop: stop })
    }

    /// Serves `html` directly from memory over loopback, with relative assets from `written_in`.
    pub fn temporary_html(
        &self,
        name: &str,
        html: Vec<u8>,
        written_in: Option<&Path>,
    ) -> Result<TemporaryPage, String> {
        let written_in = written_in
            .and_then(|folder| sikemux_process::files::real_path(folder).ok())
            .filter(|folder| !is_broad(folder));
        let listener =
            std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|error| error.to_string())?;
        listener
            .set_nonblocking(true)
            .map_err(|error| error.to_string())?;
        let port = listener
            .local_addr()
            .map_err(|error| error.to_string())?
            .port();
        let token = uuid::Uuid::new_v4().simple().to_string();
        let folder = Folder {
            root: PathBuf::new(),
            only: None,
            memory: Some((name.to_owned(), Arc::new(html))),
            media: None,
            written_in,
            token: token.clone(),
            port,
        };
        let (stop, stopped) = tokio::sync::oneshot::channel();
        crate::spawn(async move {
            let Ok(listener) = TcpListener::from_std(listener) else {
                return;
            };
            let serving = tokio::spawn(folder.serve(listener));
            let _ = stopped.await;
            serving.abort();
        });
        let mut url =
            Url::parse(&format!("http://127.0.0.1:{port}/")).map_err(|error| error.to_string())?;
        url.path_segments_mut()
            .map_err(|()| "the loopback address has no path")?
            .pop_if_empty()
            .push(&token)
            .push(name);
        Ok(TemporaryPage {
            url: url.into(),
            _stop: stop,
        })
    }

    pub fn active_paths(&self) -> HashSet<PathBuf> {
        self.shares.locked().keys().cloned().collect()
    }

    pub fn path_of(&self, url: &str) -> Option<PathBuf> {
        let (port, token, rest) = share_address(url)?;
        let shares = self.shares.locked();
        let share = shares
            .values()
            .find(|share| share.port == port && share.token == token)?;
        Some(share.root.join(safe_relative(&rest)?))
    }

    pub fn full(&self) -> bool {
        self.shares.locked().len() >= MAX_SHARES
    }

    /// Stops showing every file and folder that none of `urls` points into.
    pub fn keep_only(&self, urls: &[String]) {
        let used: Vec<(u16, String)> = urls
            .iter()
            .filter_map(|url| share_address(url).map(|(port, token, _)| (port, token)))
            .collect();
        self.shares.locked().retain(|_, share| {
            used.iter()
                .any(|(port, token)| share.port == *port && share.token == *token)
        });
    }

    fn share(
        &self,
        root: &Path,
        only: Option<PathBuf>,
        media: Option<(String, PathBuf)>,
        written_in: Option<PathBuf>,
    ) -> Result<(u16, String), String> {
        let key = only.clone().unwrap_or_else(|| root.to_path_buf());
        let mut shares = self.shares.locked();
        let same = |share: &&Share| share.media == media && share.written_in == written_in;
        if let Some(share) = shares.get(&key).filter(same) {
            return Ok((share.port, share.token.clone()));
        }
        shares.remove(&key);
        if shares.len() >= MAX_SHARES {
            return Err(format!(
                "already showing {MAX_SHARES} local files; close some of their tabs to show another"
            ));
        }
        let listener =
            std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|error| error.to_string())?;
        listener
            .set_nonblocking(true)
            .map_err(|error| error.to_string())?;
        let port = listener
            .local_addr()
            .map_err(|error| error.to_string())?
            .port();
        let token = uuid::Uuid::new_v4().simple().to_string();
        let folder = Folder {
            root: root.to_path_buf(),
            only,
            memory: None,
            media: media.clone(),
            written_in: written_in.clone(),
            token: token.clone(),
            port,
        };
        let (stop, stopped) = tokio::sync::oneshot::channel();
        crate::spawn(async move {
            let Ok(listener) = TcpListener::from_std(listener) else {
                return;
            };
            let serving = tokio::spawn(folder.serve(listener));
            let _ = stopped.await;
            serving.abort();
        });
        let share = Share {
            root: root.to_path_buf(),
            port,
            token: token.clone(),
            media,
            written_in,
            _stop: stop,
        };
        shares.insert(key, share);
        Ok((port, token))
    }
}

struct ResolvedPageFile {
    root: PathBuf,
    name: String,
    only: Option<PathBuf>,
    media: Option<(String, PathBuf)>,
    written_in: Option<PathBuf>,
}

fn resolve_page_file(
    path: &Path,
    allowed_roots: Option<&[PathBuf]>,
    media: Option<&Path>,
    written_in: Option<&Path>,
) -> Result<ResolvedPageFile, String> {
    let resolved = if path.exists() {
        path.to_path_buf()
    } else if let Some((id, dir)) = sikemux_pages::page_id_of(path).zip(path.parent()) {
        sikemux_pages::page_file(dir, id).unwrap_or_else(|| path.to_path_buf())
    } else {
        path.to_path_buf()
    };
    let mut path = sikemux_process::files::real_path(&resolved)
        .map_err(|_| format!("{} does not exist", path.display()))?;
    if path.is_dir() {
        path = path.join("index.html");
        if !path.is_file() {
            return Err(format!(
                "{} has no index.html to show; open a file inside it",
                path.parent().unwrap_or(&path).display()
            ));
        }
    }
    if let Some(roots) = allowed_roots {
        let canonical_roots: Vec<PathBuf> = roots
            .iter()
            .filter_map(|root| sikemux_process::files::real_path(root).ok())
            .collect();
        let matching_root = canonical_roots
            .iter()
            .find(|root| path.starts_with(root))
            .ok_or_else(|| {
                format!(
                    "{} is outside the project folder and cannot be opened in the browser",
                    path.display()
                )
            })?;
        if let Ok(rel) = path.strip_prefix(matching_root) {
            if rel.components().any(|component| {
                component
                    .as_os_str()
                    .to_str()
                    .is_some_and(|part| part.starts_with('.'))
            }) {
                return Err("hidden files are not shown in a tab".into());
            }
        }
    }
    let root = path
        .parent()
        .ok_or("that file has no folder")?
        .to_path_buf();
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or("that file has no name")?;
    if name.starts_with('.') {
        return Err("hidden files are not shown in a tab".into());
    }
    let only = (sikemux_pages::page_id_of(&path).is_some() || !serves_its_folder(&root))
        .then(|| path.clone());
    let media = media.and_then(|media| {
        let name = media.file_name()?.to_string_lossy().into_owned();
        Some((name, sikemux_process::files::real_path(media).ok()?))
    });
    let written_in = written_in
        .and_then(|folder| sikemux_process::files::real_path(folder).ok())
        .filter(|folder| !is_broad(folder));
    Ok(ResolvedPageFile {
        root,
        name,
        only,
        media,
        written_in,
    })
}

fn share_url(port: u16, token: &str, name: &str) -> Result<String, String> {
    let mut url =
        Url::parse(&format!("http://127.0.0.1:{port}/")).map_err(|error| error.to_string())?;
    url.path_segments_mut()
        .map_err(|()| "the loopback address has no path")?
        .pop_if_empty()
        .push(token)
        .push(name);
    Ok(url.into())
}

/// The port, token and path under it of a loopback address a share could answer.
fn share_address(url: &str) -> Option<(u16, String, String)> {
    let url = Url::parse(url).ok()?;
    if url.scheme() != "http" || url.host_str() != Some("127.0.0.1") {
        return None;
    }
    let port = url.port()?;
    let path = url.path().strip_prefix('/')?;
    let (token, rest) = path.split_once('/').unwrap_or((path, ""));
    Some((port, token.to_owned(), rest.to_owned()))
}

/// A page can read every file under the folder it came from, so only a git project shares its
/// folder. A repository at home, Downloads, Desktop or the like gathers files from anywhere and does not count.
fn serves_its_folder(folder: &Path) -> bool {
    sikemux_process::files::repo_root(folder).is_some_and(|project| !is_broad(project))
}

/// Whether `folder` gathers files from anywhere: home or above it, a folder such as Downloads,
/// or a temporary folder's root.
fn is_broad(folder: &Path) -> bool {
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

#[derive(Clone)]
struct Folder {
    root: PathBuf,
    only: Option<PathBuf>,
    memory: Option<(String, Arc<Vec<u8>>)>,
    /// A folder's name and where it is, served whole under that name.
    media: Option<(String, PathBuf)>,
    written_in: Option<PathBuf>,
    token: String,
    port: u16,
}

#[derive(Debug, PartialEq)]
enum Answer {
    File(PathBuf),
    Bytes(Arc<Vec<u8>>, &'static str),
    Redirect(String),
    Refused(u16),
}

impl Folder {
    async fn serve(self, listener: TcpListener) {
        while let Ok((stream, _)) = listener.accept().await {
            let folder = self.clone();
            tokio::spawn(async move {
                let _ = folder.handle(stream).await;
            });
        }
    }

    async fn handle(&self, mut stream: TcpStream) -> std::io::Result<()> {
        let Some(head) = read_head(&mut stream).await? else {
            return Ok(());
        };
        let request = Request::parse(&head);
        let head_only = request.method == "HEAD";
        let answer = self.answer(&request);
        match answer {
            Answer::File(path) => {
                if let Some(html) = page_html(&path) {
                    let dark = DARK_PAGES.load(Ordering::Relaxed);
                    let html = sikemux_pages::markdown_in_theme(&html, dark).unwrap_or(html);
                    return send_bytes(
                        &mut stream,
                        html.as_bytes(),
                        "text/html; charset=utf-8",
                        request.range,
                        head_only,
                    )
                    .await;
                }
                send_file(&mut stream, &path, request.range, head_only).await
            }
            Answer::Bytes(bytes, kind) => {
                send_bytes(&mut stream, &bytes, kind, request.range, head_only).await
            }
            Answer::Redirect(location) => {
                let head = response_head(
                    301,
                    "Moved Permanently",
                    "text/plain",
                    0,
                    &[("Location", &location)],
                );
                stream.write_all(head.as_bytes()).await
            }
            Answer::Refused(status) => {
                let reason = match status {
                    403 => "Forbidden",
                    405 => "Method Not Allowed",
                    _ => "Not Found",
                };
                let head = response_head(status, reason, "text/plain", reason.len() as u64, &[]);
                stream.write_all(head.as_bytes()).await?;
                stream.write_all(reason.as_bytes()).await
            }
        }
    }

    fn answer(&self, request: &Request) -> Answer {
        if !matches!(request.method.as_str(), "GET" | "HEAD") {
            return Answer::Refused(405);
        }
        let allowed_hosts = [
            format!("127.0.0.1:{}", self.port),
            format!("localhost:{}", self.port),
        ];
        if !request
            .host
            .as_deref()
            .is_some_and(|host| allowed_hosts.iter().any(|allowed| allowed == host))
        {
            return Answer::Refused(403);
        }
        let path = request.target.split(['?', '#']).next().unwrap_or_default();
        let prefix = format!("/{}", self.token);
        let Some(rest) = path.strip_prefix(&prefix) else {
            return Answer::Refused(404);
        };
        if rest.is_empty() {
            return Answer::Redirect(format!("{prefix}/"));
        }
        let Some(rest) = rest.strip_prefix('/') else {
            return Answer::Refused(404);
        };
        let Some(relative) = safe_relative(rest) else {
            return Answer::Refused(404);
        };
        if let Some((name, bytes)) = &self.memory {
            if relative == Path::new(name) {
                return Answer::Bytes(bytes.clone(), content_type(Path::new(name)));
            }
        }
        let media = (self.media.as_ref())
            .and_then(|(name, media)| Some((media, relative.strip_prefix(name).ok()?)));
        if let Some((media, inside)) = media {
            return match sikemux_process::files::real_path(media.join(inside)) {
                Ok(found) if found.starts_with(media) && found.is_file() => Answer::File(found),
                _ => Answer::Refused(404),
            };
        }
        let found = (!self.root.as_os_str().is_empty())
            .then(|| {
                let direct = self.root.join(&relative);
                sikemux_process::files::real_path(&direct).ok().or_else(|| {
                    let id = sikemux_pages::page_id_of(&direct)?;
                    let resolved = sikemux_pages::page_file(&self.root, id)?;
                    sikemux_process::files::real_path(&resolved).ok()
                })
            })
            .flatten();
        let found = found.filter(|found| {
            found.starts_with(&self.root)
                && self.only.as_ref().is_none_or(|only| {
                    only == found
                        || sikemux_pages::page_id_of(only)
                            .is_some_and(|id| sikemux_pages::page_id_of(found) == Some(id))
                })
        });
        let found = found.or_else(|| {
            let folder = self.written_in.as_ref()?;
            let found = sikemux_process::files::real_path(folder.join(&relative)).ok()?;
            found.starts_with(folder).then_some(found)
        });
        let Some(found) = found else {
            return Answer::Refused(404);
        };
        if found.is_file() {
            return Answer::File(found);
        }
        if !path.ends_with('/') {
            return Answer::Redirect(format!("{path}/"));
        }
        let index = found.join("index.html");
        if index.is_file() {
            return Answer::File(index);
        }
        Answer::Refused(404)
    }
}

/// The request path as folder names under the root, refusing `..`, hidden names and anything undecodable.
/// A kept page, or a plain `.html` Markdown write-up, read whole so it can be themed.
fn page_html(path: &Path) -> Option<String> {
    if sikemux_pages::is_compressed_page(path) {
        return sikemux_pages::read_file_html(path).ok();
    }
    let html = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"));
    if !html {
        return None;
    }
    let mut head = Vec::with_capacity(4096);
    std::fs::File::open(path)
        .ok()?
        .take(4096)
        .read_to_end(&mut head)
        .ok()?;
    let marked = String::from_utf8_lossy(&head).contains("<style id=\"sikemux-md\">");
    marked.then(|| std::fs::read_to_string(path).ok()).flatten()
}

fn safe_relative(rest: &str) -> Option<PathBuf> {
    let mut relative = PathBuf::new();
    for segment in rest.split('/').filter(|segment| !segment.is_empty()) {
        let name = percent_decode(segment)?;
        if name.starts_with('.') || name.contains(['/', '\\', '\0']) {
            return None;
        }
        relative.push(name);
    }
    Some(relative)
}

struct Request {
    method: String,
    target: String,
    host: Option<String>,
    range: Option<(u64, Option<u64>)>,
}

impl Request {
    fn parse(head: &str) -> Self {
        let mut lines = head.split("\r\n");
        let mut first = lines.next().unwrap_or_default().split(' ');
        let method = first.next().unwrap_or_default().to_owned();
        let target = first.next().unwrap_or_default().to_owned();
        let mut host = None;
        let mut range = None;
        for line in lines {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            let value = value.trim();
            if name.eq_ignore_ascii_case("host") {
                host = Some(value.to_ascii_lowercase());
            } else if name.eq_ignore_ascii_case("range") {
                range = parse_range(value);
            }
        }
        Self {
            method,
            target,
            host,
            range,
        }
    }
}

async fn read_head(stream: &mut TcpStream) -> std::io::Result<Option<String>> {
    let mut head = Vec::new();
    let mut buffer = [0u8; 2048];
    while !head.windows(4).any(|window| window == b"\r\n\r\n") {
        if head.len() > MAX_REQUEST_HEAD {
            return Ok(None);
        }
        let read = stream.read(&mut buffer).await?;
        if read == 0 {
            return Ok(None);
        }
        head.extend_from_slice(buffer.get(..read).unwrap_or_default());
    }
    Ok(Some(String::from_utf8_lossy(&head).into_owned()))
}

async fn send_bytes(
    stream: &mut TcpStream,
    bytes: &[u8],
    kind: &str,
    range: Option<(u64, Option<u64>)>,
    head_only: bool,
) -> std::io::Result<()> {
    let size = bytes.len() as u64;
    let (start, end) = match range {
        Some((start, end)) if start < size => (start, end.unwrap_or(size - 1).min(size - 1)),
        Some(_) => {
            let range = format!("bytes */{size}");
            let head = response_head(
                416,
                "Range Not Satisfiable",
                kind,
                0,
                &[("Content-Range", &range)],
            );
            return stream.write_all(head.as_bytes()).await;
        }
        None => (0, size.saturating_sub(1)),
    };
    let length = if size == 0 {
        0
    } else {
        end.saturating_sub(start) + 1
    };
    let head = if range.is_some() {
        let content_range = format!("bytes {start}-{end}/{size}");
        response_head(
            206,
            "Partial Content",
            kind,
            length,
            &[("Content-Range", &content_range)],
        )
    } else {
        response_head(200, "OK", kind, length, &[])
    };
    stream.write_all(head.as_bytes()).await?;
    if head_only || length == 0 {
        return Ok(());
    }
    let slice = bytes
        .get(start as usize..(start + length) as usize)
        .unwrap_or_default();
    stream.write_all(slice).await
}

async fn send_file(
    stream: &mut TcpStream,
    path: &Path,
    range: Option<(u64, Option<u64>)>,
    head_only: bool,
) -> std::io::Result<()> {
    let mut file = std::fs::File::open(path)?;
    let size = file.metadata()?.len();
    let kind = content_type(path);
    let (start, end) = match range {
        Some((start, end)) if start < size => (start, end.unwrap_or(size - 1).min(size - 1)),
        Some(_) => {
            let range = format!("bytes */{size}");
            let head = response_head(
                416,
                "Range Not Satisfiable",
                kind,
                0,
                &[("Content-Range", &range)],
            );
            return stream.write_all(head.as_bytes()).await;
        }
        None => (0, size.saturating_sub(1)),
    };
    let length = if size == 0 {
        0
    } else {
        end.saturating_sub(start) + 1
    };
    let head = if range.is_some() {
        let content_range = format!("bytes {start}-{end}/{size}");
        response_head(
            206,
            "Partial Content",
            kind,
            length,
            &[("Content-Range", &content_range)],
        )
    } else {
        response_head(200, "OK", kind, length, &[])
    };
    stream.write_all(head.as_bytes()).await?;
    if head_only || length == 0 {
        return Ok(());
    }
    file.seek(SeekFrom::Start(start))?;
    let mut remaining = file.take(length);
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let read = remaining.read(&mut chunk)?;
        if read == 0 {
            return Ok(());
        }
        stream
            .write_all(chunk.get(..read).unwrap_or_default())
            .await?;
    }
}

fn response_head(
    status: u16,
    reason: &str,
    kind: &str,
    length: u64,
    extra: &[(&str, &str)],
) -> String {
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {kind}\r\nContent-Length: {length}\r\nCache-Control: no-store\r\nAccept-Ranges: bytes\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n"
    );
    for (name, value) in extra {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    head
}

#[cfg(test)]
#[path = "local_files_tests.rs"]
mod tests;
