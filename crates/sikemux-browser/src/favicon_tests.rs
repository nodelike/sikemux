use super::*;

fn link(rel: &str, href: &str, sizes: &str, kind: &str) -> IconLink {
    IconLink {
        rel: rel.into(),
        href: href.into(),
        sizes: sizes.into(),
        kind: kind.into(),
    }
}

fn page() -> Url {
    Url::parse("https://a.test/deep/page?x=1").unwrap()
}

#[test]
fn a_page_that_declares_nothing_falls_back_to_the_site_root() {
    assert_eq!(
        choose(&[], &page()).unwrap().as_str(),
        "https://a.test/favicon.ico"
    );
}

#[test]
fn a_drawing_wins_then_the_smallest_icon_big_enough_to_stay_sharp() {
    let links = [
        link("icon", "https://a.test/16.png", "16x16", "image/png"),
        link("icon", "https://a.test/32.png", "32x32", "image/png"),
        link("icon", "https://a.test/512.png", "512x512", "image/png"),
    ];
    assert_eq!(
        choose(&links, &page()).unwrap().as_str(),
        "https://a.test/32.png"
    );
    let with_drawing = [
        links[1].clone(),
        link("icon", "https://a.test/mark.svg?v=2", "", ""),
    ];
    assert_eq!(
        choose(&with_drawing, &page()).unwrap().as_str(),
        "https://a.test/mark.svg?v=2"
    );
}

#[test]
fn an_icon_of_unsaid_size_beats_one_too_small_to_look_right() {
    let links = [
        link("shortcut icon", "https://a.test/favicon.ico", "", ""),
        link("icon", "https://a.test/16.png", "16x16", "image/png"),
    ];
    assert_eq!(
        choose(&links, &page()).unwrap().as_str(),
        "https://a.test/favicon.ico"
    );
}

#[test]
fn the_home_screen_tile_is_a_last_resort() {
    let both = [
        link("apple-touch-icon", "https://a.test/tile.png", "180x180", ""),
        link("icon", "https://a.test/favicon.ico", "", ""),
    ];
    assert_eq!(
        choose(&both, &page()).unwrap().as_str(),
        "https://a.test/favicon.ico"
    );
    let tile_only = [both[0].clone()];
    assert_eq!(
        choose(&tile_only, &page()).unwrap().as_str(),
        "https://a.test/tile.png"
    );
}

#[test]
fn declarations_come_back_wrapped_as_a_json_string() {
    let raw = serde_json::to_string(
        r#"[{"rel":"icon","href":"https://a.test/i.png","sizes":"32x32","type":"image/png"}]"#,
    )
    .unwrap();
    assert_eq!(
        parse_links(&raw),
        vec![link("icon", "https://a.test/i.png", "32x32", "image/png")]
    );
    assert!(parse_links("not json").is_empty());
    assert!(parse_links("\"[]\"").is_empty());
}

async fn serve(content_type: &str, body: Vec<u8>) -> Url {
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    answer_once(head, body).await
}

async fn answer_once(head: String, body: Vec<u8>) -> Url {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}/icon", listener.local_addr().unwrap())).unwrap();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut scratch = [0_u8; 1024];
        let _ = stream.read(&mut scratch).await;
        stream.write_all(head.as_bytes()).await.unwrap();
        stream.write_all(&body).await.unwrap();
        let _ = stream.shutdown().await;
    });
    url
}

#[tokio::test]
async fn a_fetched_icon_comes_back_inline_under_the_name_its_bytes_give_it() {
    let png = b"\x89PNG\r\n\x1a\nbody".to_vec();
    let url = serve("application/octet-stream", png.clone()).await;
    assert_eq!(fetch(&url, &url).await, Some(data_url("image/png", &png)));
}

#[tokio::test]
async fn a_page_of_html_and_an_oversized_file_are_both_refused() {
    let html = serve("image/x-icon", b"<!doctype html><html>gone</html>".to_vec()).await;
    assert_eq!(fetch(&html, &html).await, None);
    let huge = serve("image/png", vec![b'x'; MAX_BYTES + 1]).await;
    assert_eq!(fetch(&huge, &huge).await, None);
}

#[tokio::test]
async fn a_page_elsewhere_cannot_have_this_machine_fetched() {
    let png = b"\x89PNG\r\n\x1a\nbody".to_vec();
    let local = serve("image/png", png.clone()).await;
    assert_eq!(fetch(&local, &page()).await, None);
    let mut by_name = serve("image/png", png).await;
    by_name.set_host(Some("localhost")).unwrap();
    assert_eq!(fetch(&by_name, &page()).await, None);
    for address in [
        "http://169.254.169.254/icon",
        "http://[::1]/icon",
        "http://10.0.0.1/icon",
    ] {
        assert_eq!(fetch(&Url::parse(address).unwrap(), &page()).await, None);
    }
}

#[tokio::test]
async fn an_icon_on_the_pages_own_host_may_not_redirect_off_it() {
    let png = b"\x89PNG\r\n\x1a\nbody".to_vec();
    let mut elsewhere = serve("image/png", png).await;
    elsewhere.set_host(Some("localhost")).unwrap();
    let head = format!(
        "HTTP/1.1 302 Found\r\nLocation: {elsewhere}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let icon = answer_once(head, Vec::new()).await;
    assert_eq!(fetch(&icon, &icon).await, None);
}

#[test]
fn an_icon_survives_the_next_page_of_the_same_site_only() {
    assert!(same_site("https://a.test/one", "https://a.test/two"));
    assert!(!same_site("https://a.test/one", "https://b.test/one"));
    assert!(!same_site("about:blank", "https://a.test/one"));
}
