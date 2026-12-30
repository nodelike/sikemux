use super::*;

fn folder() -> (tempfile::TempDir, Folder) {
    let dir = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(dir.path()).unwrap();
    std::fs::write(root.join("index.html"), "<h1>hi</h1>").unwrap();
    std::fs::write(root.join(".env"), "SECRET=1").unwrap();
    std::fs::create_dir(root.join("assets")).unwrap();
    std::fs::write(root.join("assets/app one.js"), "1").unwrap();
    let folder = Folder {
        root,
        only: None,
        memory: None,
        target: Arc::new(Mutex::new(ShareTarget::default())),
        token: "t0k".into(),
        port: 4000,
    };
    (dir, folder)
}

fn get(folder: &Folder, target: &str) -> Answer {
    folder.answer(&Request::parse(&format!(
        "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:4000\r\n\r\n"
    )))
}

#[test]
fn files_under_the_token_are_served_and_folders_fall_back_to_index() {
    let (_dir, folder) = folder();
    let root = folder.root.clone();
    assert_eq!(get(&folder, "/t0k/"), Answer::File(root.join("index.html")));
    assert_eq!(
        get(&folder, "/t0k/index.html?v=2#top"),
        Answer::File(root.join("index.html"))
    );
    assert_eq!(
        get(&folder, "/t0k/assets/app%20one.js"),
        Answer::File(root.join("assets/app one.js"))
    );
    assert_eq!(get(&folder, "/t0k"), Answer::Redirect("/t0k/".into()));
    assert_eq!(
        get(&folder, "/t0k/assets"),
        Answer::Redirect("/t0k/assets/".into())
    );
    assert_eq!(get(&folder, "/t0k/assets/"), Answer::Refused(404));
}

#[test]
fn a_file_shown_alone_serves_nothing_beside_it() {
    let (_dir, mut folder) = folder();
    let page = folder.root.join("index.html");
    folder.only = Some(page.clone());
    assert_eq!(get(&folder, "/t0k/index.html"), Answer::File(page));
    assert_eq!(get(&folder, "/t0k/"), Answer::Refused(404));
    assert_eq!(
        get(&folder, "/t0k/assets/app%20one.js"),
        Answer::Refused(404)
    );
}

#[test]
fn nothing_outside_the_folder_or_hidden_is_served() {
    let (_dir, folder) = folder();
    for target in [
        "/index.html",
        "/other/index.html",
        "/t0kx/index.html",
        "/t0k/../t0k/index.html",
        "/t0k/%2e%2e/etc/passwd",
        "/t0k/..%2Fetc%2Fpasswd",
        "/t0k/.env",
        "/t0k/%2Eenv",
        "/t0k/assets/%ZZ",
        "/t0k/missing.html",
    ] {
        assert_eq!(get(&folder, target), Answer::Refused(404), "{target}");
    }
}

#[cfg(unix)]
#[test]
fn a_symlink_out_of_the_folder_is_refused() {
    let (_dir, folder) = folder();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.txt"), "x").unwrap();
    std::os::unix::fs::symlink(outside.path(), folder.root.join("link")).unwrap();
    assert_eq!(get(&folder, "/t0k/link/secret.txt"), Answer::Refused(404));
}

#[test]
fn other_hosts_and_methods_are_refused() {
    let (_dir, folder) = folder();
    let rebound = Request::parse("GET /t0k/ HTTP/1.1\r\nHost: evil.test:4000\r\n\r\n");
    assert_eq!(folder.answer(&rebound), Answer::Refused(403));
    let hostless = Request::parse("GET /t0k/ HTTP/1.1\r\n\r\n");
    assert_eq!(folder.answer(&hostless), Answer::Refused(403));
    let post = Request::parse("POST /t0k/ HTTP/1.1\r\nHost: 127.0.0.1:4000\r\n\r\n");
    assert_eq!(folder.answer(&post), Answer::Refused(405));
    let localhost = Request::parse("GET /t0k/ HTTP/1.1\r\nHost: LOCALHOST:4000\r\n\r\n");
    assert_eq!(
        folder.answer(&localhost),
        Answer::File(folder.root.join("index.html"))
    );
}

#[test]
fn only_a_project_serves_the_files_beside_a_page() {
    let home = sikemux_process::files::real_path(std::env::var("HOME").unwrap()).unwrap();
    assert!(!serves_its_folder(Path::new("/")));
    assert!(!serves_its_folder(&home));
    assert!(!serves_its_folder(&home.join("Downloads")));
    assert!(!serves_its_folder(&home.join("Downloads/site")));
    assert!(!serves_its_folder(&home.join("site-without-git")));
    let downloads = tempfile::tempdir().unwrap();
    let repo = sikemux_process::files::real_path(downloads.path())
        .unwrap()
        .join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir(repo.join("docs")).unwrap();
    assert!(!serves_its_folder(
        &sikemux_process::files::real_path(downloads.path()).unwrap()
    ));
    assert!(serves_its_folder(&repo.join("docs")));
}

#[tokio::test]
async fn a_shared_file_is_fetched_over_loopback() {
    let (dir, _) = folder();
    let files = LocalFiles::default();
    let url = files
        .url_for(&dir.path().join("assets/app one.js"))
        .unwrap();
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
    assert!(
        url.ends_with("/app%20one.js") || url.ends_with("/app one.js"),
        "{url}"
    );
    let parsed = Url::parse(&url).unwrap();
    let port = parsed.port().unwrap();
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nRange: bytes=0-\r\n\r\n",
        parsed.path()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    assert!(response.starts_with("HTTP/1.1 206"), "{response}");
    assert!(
        response.contains("Content-Range: bytes 0-0/1"),
        "{response}"
    );
    assert!(response.ends_with("\r\n\r\n1"), "{response}");
    let folder_page = files.url_for(dir.path()).unwrap();
    assert!(folder_page.ends_with("/index.html"), "{folder_page}");
    assert!(files.url_for(&dir.path().join("assets")).is_err());
    assert!(files.url_for(&dir.path().join(".env")).is_err());
    assert!(files.url_for(&dir.path().join("nope.html")).is_err());
}

#[tokio::test]
async fn compressed_pages_are_decompressed_over_loopback() {
    let dir = tempfile::tempdir().unwrap();
    let pages = dir.path().join("pages");
    let source = dir.path().join("card.html");
    std::fs::write(&source, "<!doctype html><p>zstd page</p>").unwrap();
    let published = sikemux_pages::publish(&pages, &source, "Card").unwrap();
    let zst_path = sikemux_pages::compressed_file(&pages, &published.id);
    let legacy_path = pages.join(format!("{}.html", published.id));
    assert!(zst_path.is_file());
    assert!(!legacy_path.exists());

    let files = LocalFiles::default();
    // Opening via legacy `.html` path resolves transparently to `.html.zst`.
    let url = files.page_url(&legacy_path, None, None).unwrap();
    let parsed = Url::parse(&url).unwrap();
    let port = parsed.port().unwrap();
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n",
        parsed.path()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(
        response.contains("Content-Type: text/html; charset=utf-8"),
        "{response}"
    );
    assert!(!response.contains("id=\"sikemux-theme\""), "{response}");
    assert!(response.contains("<p>zstd page</p>"), "{response}");
}

async fn http_get(port: u16, path: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}

#[tokio::test]
async fn overwriting_page_keeps_port_and_token_while_updating_written_in_and_media() {
    let dir = tempfile::tempdir().unwrap();
    let pages = dir.path().join("pages");
    let dir_a = dir.path().join("dir_a");
    let dir_b = dir.path().join("dir_b");
    let media_dir = dir.path().join("media_v2");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();
    std::fs::create_dir_all(&media_dir).unwrap();
    std::fs::write(dir_a.join("only_a.txt"), "from-dir-a").unwrap();
    std::fs::write(dir_a.join("shared.txt"), "stale-a").unwrap();
    std::fs::write(dir_b.join("shared.txt"), "fresh-b").unwrap();
    std::fs::write(media_dir.join("clip.txt"), "media-v2-bytes").unwrap();

    let src_v1 = dir_a.join("doc.html");
    std::fs::write(&src_v1, "<!doctype html><p>version 1</p>").unwrap();
    let published = sikemux_pages::publish(&pages, &src_v1, "Doc").unwrap();
    let zst_path = sikemux_pages::compressed_file(&pages, &published.id);
    assert!(zst_path.is_file());

    let files = LocalFiles::default();
    let url_v1 = files
        .page_url(&zst_path, None, Some(dir_a.as_path()))
        .unwrap();
    let (port_v1, token_v1, _) = share_address(&url_v1).unwrap();

    let v1_body = http_get(port_v1, Url::parse(&url_v1).unwrap().path()).await;
    assert!(v1_body.starts_with("HTTP/1.1 200"), "{v1_body}");
    assert!(v1_body.contains("<p>version 1</p>"), "{v1_body}");
    let v1_asset = http_get(port_v1, &format!("/{token_v1}/shared.txt")).await;
    assert!(v1_asset.ends_with("\r\n\r\nstale-a"), "{v1_asset}");

    // Overwrite the same compressed artifact on disk and switch written_in + media.
    sikemux_pages::write_compressed_html(&pages, &published.id, "<!doctype html><p>version 2</p>")
        .unwrap();

    let url_v2 = files
        .page_url(&zst_path, Some(media_dir.as_path()), Some(dir_b.as_path()))
        .unwrap();
    let (port_v2, token_v2, _) = share_address(&url_v2).unwrap();
    assert_eq!(port_v2, port_v1, "overwrite must keep the loopback port");
    assert_eq!(token_v2, token_v1, "overwrite must keep the share token");
    assert_eq!(url_v2, url_v1);

    // Fetching the original URL serves v2 HTML and resolves assets from dir_b and media_dir only.
    let v2_body = http_get(port_v1, Url::parse(&url_v1).unwrap().path()).await;
    assert!(v2_body.starts_with("HTTP/1.1 200"), "{v2_body}");
    assert!(v2_body.contains("<p>version 2</p>"), "{v2_body}");

    let b_asset = http_get(port_v1, &format!("/{token_v1}/shared.txt")).await;
    assert!(b_asset.starts_with("HTTP/1.1 200"), "{b_asset}");
    assert!(b_asset.ends_with("\r\n\r\nfresh-b"), "{b_asset}");

    let a_asset = http_get(port_v1, &format!("/{token_v1}/only_a.txt")).await;
    assert!(
        a_asset.starts_with("HTTP/1.1 404"),
        "dir_a assets must no longer resolve after overwrite: {a_asset}"
    );

    let media_asset = http_get(port_v1, &format!("/{token_v1}/media_v2/clip.txt")).await;
    assert!(media_asset.starts_with("HTTP/1.1 200"), "{media_asset}");
    assert!(
        media_asset.ends_with("\r\n\r\nmedia-v2-bytes"),
        "{media_asset}"
    );
}
