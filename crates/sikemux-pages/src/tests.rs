use std::path::Path;
use std::time::Duration;

use sha2::{Digest, Sha256};

use super::storage::{blobs_dir, gc_blobs_older_than};
use super::*;

#[test]
fn markup_goes_after_the_doctype_or_first() {
    assert_eq!(
        insert_head("<!DOCTYPE html>\n<html><p>hi", "<x>"),
        "<!DOCTYPE html><x>\n<html><p>hi"
    );
    assert_eq!(
        insert_head("  <!doctype html><p>", "<x>"),
        "  <!doctype html><x><p>"
    );
    assert_eq!(insert_head("<html><p>", "<x>"), "<x><html><p>");
    assert_eq!(insert_head("\u{feff}<p>", "<x>"), "<x><p>");
}

#[test]
#[cfg(unix)]
fn local_pictures_are_inlined_and_remote_ones_left() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("shots")).unwrap();
    std::fs::write(dir.path().join("shots/a.png"), [1u8, 2, 3]).unwrap();
    let absolute = dir.path().join("shots/a.png");
    let source = dir.path().join("page.html");
    std::fs::write(
        &source,
        format!(
            "<img src=\"shots/a.png\"><div style=\"background:url({})\"></div><script>const s='{}'</script><img src=\"https://x.test/b.png\"><img src=\"//cdn.test/c.png\">",
            absolute.display(),
            absolute.display()
        ),
    )
    .unwrap();
    let page = build(&source, None, None).unwrap();
    assert_eq!(page.matches("data:image/png;base64,AQID").count(), 3);
    assert!(page.contains("https://x.test/b.png"));
    assert!(page.contains("//cdn.test/c.png"));
}

#[test]
fn local_fonts_are_inlined() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("Figtree.woff2"), [7u8]).unwrap();
    let source = dir.path().join("page.html");
    std::fs::write(
        &source,
        "<style>@font-face{font-family:F;src:url(Figtree.woff2) format(\"woff2\")}</style>",
    )
    .unwrap();
    let page = build(&source, None, None).unwrap();
    assert!(
        page.contains("url(data:font/woff2;base64,Bw==) format(\"woff2\")"),
        "{page}"
    );
}

#[test]
fn file_url_fonts_and_images_are_inlined_and_respect_allowed_roots() {
    let dir = tempfile::tempdir().unwrap();
    let font_dir = dir.path().join("My Fonts");
    std::fs::create_dir_all(&font_dir).unwrap();
    let font = font_dir.join("Figtree_400Regular.ttf");
    std::fs::write(&font, [1u8, 2, 3, 4]).unwrap();
    let img = dir.path().join("shot.png");
    std::fs::write(&img, [5u8, 6, 7]).unwrap();

    let outside = tempfile::tempdir().unwrap();
    let outside_font = outside.path().join("Secret.ttf");
    std::fs::write(&outside_font, [9u8]).unwrap();

    let font_url = url::Url::from_file_path(&font).unwrap().to_string();
    let img_url = url::Url::from_file_path(&img).unwrap().to_string();
    let source = dir.path().join("mockup.html");
    std::fs::write(
        &source,
        format!(
            "<style>@font-face{{font-family:'Figtree';src:url('{font_url}') format('truetype')}}</style><img src=\"{img_url}\">"
        ),
    )
    .unwrap();
    let page = build(&source, None, Some(&[dir.path()])).unwrap();
    assert!(
        page.contains("url('data:font/ttf;base64,AQIDBA==') format('truetype')"),
        "{page}"
    );
    assert!(
        page.contains("src=\"data:image/png;base64,BQYH\""),
        "{page}"
    );

    let outside_url = url::Url::from_file_path(&outside_font).unwrap().to_string();
    let blocked = dir.path().join("blocked.html");
    std::fs::write(
        &blocked,
        format!("<style>@font-face{{src:url('{outside_url}')}}</style>"),
    )
    .unwrap();
    let err = build(&blocked, None, Some(&[dir.path()])).unwrap_err();
    assert!(err.contains("outside the allowed folder"), "{err}");
}

#[test]
fn a_kept_page_keeps_its_video_beside_it() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("ademark.mp4"), [9u8; 4]).unwrap();
    let source = dir.path().join("draft.html");
    std::fs::write(&source, "<video src=\"ademark.mp4\" controls></video>").unwrap();
    let kept = dir.path().join("kept");
    let page = publish(&kept, &source, "Draft").unwrap();
    std::fs::remove_file(dir.path().join("ademark.mp4")).unwrap();
    assert!(compressed_file(&kept, &page.id).is_file());
    assert!(!kept.join(format!("{}.html", page.id)).exists());
    let html = read_html(&kept, &page.id).unwrap();
    let video = format!("{}/0-ademark.mp4", page.id);
    assert!(html.contains(&format!("src=\"{video}\"")), "{html}");
    assert_eq!(std::fs::read(kept.join(video)).unwrap(), [9u8; 4]);
}

#[test]
fn a_page_shown_again_by_id_has_the_file_as_it_is_now() {
    let dir = tempfile::tempdir().unwrap();
    let kept = dir.path().join("kept");
    let source = dir.path().join("mockup.html");
    std::fs::write(&source, "<p>first</p>").unwrap();
    let page = publish(&kept, &source, "Mockup").unwrap();
    std::fs::write(&source, "<p>redrawn</p>").unwrap();
    assert!(refresh(&kept, &page.id).unwrap());
    let html = read_html(&kept, &page.id).unwrap();
    assert!(html.contains("redrawn") && html.contains("<title>Mockup</title>"));
}

#[test]
fn a_missing_picture_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("page.html");
    std::fs::write(&source, "<img src=\"gone.webp\">").unwrap();
    let error = build(&source, None, None).unwrap_err();
    assert!(error.contains("gone.webp"), "{error}");
}

#[test]
fn only_page_ids_are_served() {
    assert!(is_page_id("0123456789abcdef0123456789abcdef"));
    assert!(!is_page_id("../../etc/passwd"));
    assert!(!is_page_id("0123456789abcdef0123456789abcde"));
    assert_eq!(
        page_id_of(Path::new("/tmp/0123456789abcdef0123456789abcdef.html.zst")),
        Some("0123456789abcdef0123456789abcdef")
    );
    assert_eq!(
        page_id_of(Path::new("/tmp/0123456789abcdef0123456789abcdef.html")),
        Some("0123456789abcdef0123456789abcdef")
    );
}

#[test]
fn pages_compress_deduplicate_blobs_and_gc_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let kept = dir.path().join("kept");
    let shared_font: Vec<u8> = (0..8192u32).map(|i| ((i * 31) % 251) as u8).collect();
    std::fs::write(dir.path().join("Figtree.woff2"), &shared_font).unwrap();
    let unique_img: Vec<u8> = (0..4096u32).map(|i| ((i * 17 + 5) % 251) as u8).collect();
    std::fs::write(dir.path().join("shot.png"), &unique_img).unwrap();

    let source_a = dir.path().join("a.html");
    let repeated_markup = "<p>Some repeated report body text.</p>".repeat(200);
    std::fs::write(
        &source_a,
        format!(
            "<!doctype html><style>@font-face{{src:url(Figtree.woff2)}}</style><img src=\"shot.png\">{repeated_markup}"
        ),
    )
    .unwrap();
    let source_b = dir.path().join("b.html");
    std::fs::write(
        &source_b,
        format!(
            "<!doctype html><style>@font-face{{src:url(Figtree.woff2)}}</style>{repeated_markup}"
        ),
    )
    .unwrap();

    let page_a = publish(&kept, &source_a, "Report A").unwrap();
    let page_b = publish(&kept, &source_b, "Report B").unwrap();

    let expected_a = insert_head(
        &build(&source_a, None, None).unwrap(),
        "<title>Report A</title>",
    );
    let expected_b = insert_head(
        &build(&source_b, None, None).unwrap(),
        "<title>Report B</title>",
    );
    assert_eq!(read_html(&kept, &page_a.id).unwrap(), expected_a);
    assert_eq!(read_html(&kept, &page_b.id).unwrap(), expected_b);
    assert_eq!(title(&kept, &page_a.id).as_deref(), Some("Report A"));
    assert_eq!(title(&kept, &page_b.id).as_deref(), Some("Report B"));

    // Shared font is stored once in blobs/ alongside the unique image (2 blobs total).
    let blobs_count = std::fs::read_dir(blobs_dir(&kept)).unwrap().count();
    assert_eq!(blobs_count, 2);

    // Compressed files + deduplicated blobs must be much smaller than raw duplicated HTML.
    let compressed_bytes = std::fs::metadata(compressed_file(&kept, &page_a.id))
        .unwrap()
        .len()
        + std::fs::metadata(compressed_file(&kept, &page_b.id))
            .unwrap()
            .len();
    let blob_bytes: u64 = std::fs::read_dir(blobs_dir(&kept))
        .unwrap()
        .flatten()
        .map(|e| e.metadata().unwrap().len())
        .sum();
    assert!(
        (compressed_bytes + blob_bytes) < (expected_a.len() + expected_b.len()) as u64 / 2,
        "expected >50% reduction, got {} vs {}",
        compressed_bytes + blob_bytes,
        expected_a.len() + expected_b.len()
    );

    // Removing page A and running GC drops only the unreferenced image blob, keeping the shared font.
    remove_page_files(&kept, &page_a.id);
    assert_eq!(gc_blobs_older_than(&kept, Duration::ZERO), 1);
    assert_eq!(std::fs::read_dir(blobs_dir(&kept)).unwrap().count(), 1);
    assert_eq!(read_html(&kept, &page_b.id).unwrap(), expected_b);
}

#[test]
fn sharing_inlines_small_media_and_refuses_when_over_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("clip.mp4"), [1u8, 2, 3, 4]).unwrap();
    std::fs::write(dir.path().join("app.js"), "console.log('hi');").unwrap();
    std::fs::write(dir.path().join("look.css"), "body{color:red}").unwrap();
    let source = dir.path().join("demo.html");
    std::fs::write(
        &source,
        "<link rel=\"stylesheet\" href=\"look.css\"><video src=\"clip.mp4\"></video><script src=\"app.js\"></script>",
    )
    .unwrap();
    let kept = dir.path().join("kept");
    let page = publish(&kept, &source, "Demo").unwrap();
    let html = read_html(&kept, &page.id).unwrap();
    assert!(html.contains(&format!("{}/0-clip.mp4", page.id)));

    let shared = for_share(&kept, &page.id, &html, MAX_SHARED_HTML_BYTES).unwrap();
    assert!(
        shared.contains("data:video/mp4;base64,AQIDBA=="),
        "{shared}"
    );
    assert!(
        shared.contains("<style>body{color:red}</style>"),
        "{shared}"
    );
    assert!(
        shared.contains("<script>console.log('hi');</script>"),
        "{shared}"
    );
    assert!(!shared.contains(&format!("{}/0-clip.mp4", page.id)));

    let too_big_clip = dir.path().join("big.mp4");
    std::fs::write(&too_big_clip, [7u8; 256]).unwrap();
    std::fs::write(&source, "<video src=\"big.mp4\"></video>").unwrap();
    let big_page = publish(&kept, &source, "Big").unwrap();
    let big_html = read_html(&kept, &big_page.id).unwrap();
    let too_big = for_share(&kept, &big_page.id, &big_html, big_html.len() + 16).unwrap_err();
    assert!(too_big.contains("too large"), "{too_big}");

    std::fs::write(dir.path().join("child.html"), "<p>nested</p>").unwrap();
    std::fs::write(&source, "<iframe src=\"child.html\"></iframe>").unwrap();
    let nested = publish(&kept, &source, "Nested").unwrap();
    let nested_html = read_html(&kept, &nested.id).unwrap();
    let refused = for_share(&kept, &nested.id, &nested_html, MAX_SHARED_HTML_BYTES).unwrap_err();
    assert!(refused.contains("child.html"), "{refused}");
}

#[test]
fn lazy_html_keeps_media_and_rewrites_dehydrated_blobs_without_size_cap() {
    let dir = tempfile::tempdir().unwrap();
    let kept = dir.path().join("kept");
    let big_video = vec![0x42u8; (11 * MIB) as usize];
    std::fs::write(dir.path().join("demo.mp4"), &big_video).unwrap();
    let img: Vec<u8> = (0..4096u32).map(|i| ((i * 19 + 3) % 251) as u8).collect();
    std::fs::write(dir.path().join("shot.png"), &img).unwrap();
    let large_img = vec![0x89u8; (3 * MIB) as usize];
    std::fs::write(dir.path().join("huge.png"), &large_img).unwrap();
    let source = dir.path().join("gallery.html");
    std::fs::write(
        &source,
        "<video src=\"demo.mp4\"></video><img src=\"shot.png\"><img src=\"huge.png\">",
    )
    .unwrap();

    let page = publish(&kept, &source, "Gallery").unwrap();
    let lazy = read_lazy_html(&kept, &page.id).unwrap();
    assert!(lazy.contains(&format!("{}/0-demo.mp4", page.id)), "{lazy}");
    assert!(lazy.contains(&format!("{}/2-huge.png", page.id)), "{lazy}");
    assert!(lazy.contains(&format!("{}/blobs/", page.id)), "{lazy}");
    assert!(!lazy.contains(";base64,"), "{lazy}");
    assert!(lazy.contains("media-src 'self' sikemux-page: data: blob:"));
    assert!(lazy.len() < 16 * 1024);

    let raw_html = read_html(&kept, &page.id).unwrap();
    assert!(
        for_standalone(&kept, &page.id, &raw_html, MAX_STANDALONE_HTML_BYTES).is_err(),
        "standalone path must still enforce 10 MiB cap for 0.2.0 clients"
    );
}

#[test]
fn page_asset_chunks_clamps_handles_eof_and_blocks_traversal() {
    let dir = tempfile::tempdir().unwrap();
    let kept = dir.path().join("kept");
    let payload: Vec<u8> = (0..(MAX_PAGE_ASSET_CHUNK_BYTES as usize + 512))
        .map(|i| (i % 251) as u8)
        .collect();
    std::fs::write(dir.path().join("clip.mp4"), &payload).unwrap();
    let blob_img: Vec<u8> = (0..2048u32).map(|i| ((i * 7) % 251) as u8).collect();
    std::fs::write(dir.path().join("card.png"), &blob_img).unwrap();
    let source_a = dir.path().join("a.html");
    std::fs::write(
        &source_a,
        "<video src=\"clip.mp4\"></video><img src=\"card.png\">",
    )
    .unwrap();
    let page_a = publish(&kept, &source_a, "A").unwrap();

    let other_img: Vec<u8> = (0..2048u32).map(|i| ((i * 13 + 1) % 251) as u8).collect();
    std::fs::write(dir.path().join("secret.png"), &other_img).unwrap();
    let source_b = dir.path().join("b.html");
    std::fs::write(&source_b, "<img src=\"secret.png\">").unwrap();
    let page_b = publish(&kept, &source_b, "B").unwrap();

    // Clamped to 1 MiB even when caller asks for 10 MiB.
    let first = read_page_asset(&kept, &page_a.id, "0-clip.mp4", 0, Some(10 * MIB)).unwrap();
    assert_eq!(first.offset, 0);
    assert_eq!(first.total_size, payload.len() as u64);
    assert_eq!(first.bytes.len(), MAX_PAGE_ASSET_CHUNK_BYTES as usize);
    assert_eq!(first.bytes, payload[..MAX_PAGE_ASSET_CHUNK_BYTES as usize]);
    assert_eq!(first.content_type, "video/mp4");
    assert!(!first.etag.is_empty());

    // Second chunk reads remaining 512 bytes.
    let second = read_page_asset(
        &kept,
        &page_a.id,
        "0-clip.mp4",
        MAX_PAGE_ASSET_CHUNK_BYTES,
        Some(4096),
    )
    .unwrap();
    assert_eq!(second.offset, MAX_PAGE_ASSET_CHUNK_BYTES);
    assert_eq!(second.bytes.len(), 512);
    assert_eq!(second.bytes, payload[MAX_PAGE_ASSET_CHUNK_BYTES as usize..]);
    assert_eq!(second.etag, first.etag);

    // Offset at or past EOF returns empty bytes cleanly.
    let eof = read_page_asset(
        &kept,
        &page_a.id,
        "0-clip.mp4",
        payload.len() as u64,
        Some(64),
    )
    .unwrap();
    assert!(eof.bytes.is_empty());
    assert_eq!(eof.total_size, payload.len() as u64);

    // Dehydrated blob referenced by page A succeeds; blob from page B is denied for page A.
    let hash_a = hex::encode(Sha256::digest(&blob_img));
    let hash_b = hex::encode(Sha256::digest(&other_img));
    let blob =
        read_page_asset(&kept, &page_a.id, &format!("blobs/{hash_a}"), 0, Some(4096)).unwrap();
    assert_eq!(blob.bytes, blob_img);
    assert_eq!(blob.content_type, "image/png");
    assert_eq!(blob.etag, format!("\"{hash_a}\""));
    assert!(read_page_asset(&kept, &page_a.id, &format!("blobs/{hash_b}"), 0, None).is_err());
    assert!(read_page_asset(&kept, &page_b.id, &format!("blobs/{hash_b}"), 0, None).is_ok());

    // Path traversal & encoded traversal attempts are rejected.
    for bad in [
        "../secret.txt",
        "%2e%2e/secret.txt",
        "sub/%2e%2e/%2e%2e/etc/passwd",
        "/etc/passwd",
        "%2fetc%2fpasswd",
        ".hidden",
        "0-clip.mp4/../../x",
        "a\\b",
        "",
    ] {
        assert!(
            read_page_asset(&kept, &page_a.id, bad, 0, Some(64)).is_err(),
            "expected rejection for {bad:?}"
        );
    }

    // Symlink inside page media folder escaping outside must be rejected.
    #[cfg(unix)]
    {
        let outside = dir.path().join("outside.txt");
        std::fs::write(&outside, b"top secret").unwrap();
        let escape = media_folder(&kept, &page_a.id).join("escape.txt");
        std::os::unix::fs::symlink(&outside, &escape).unwrap();
        assert!(read_page_asset(&kept, &page_a.id, "escape.txt", 0, Some(64)).is_err());
    }
}

#[test]
fn markdown_and_html_prepare_handle_mobile_viewport_and_responsive_rules() {
    let dir = tempfile::tempdir().unwrap();
    let md = dir.path().join("report.md");
    std::fs::write(
        &md,
        "# Weekly Report\n\n| Col A | Col B | Col C |\n| --- | --- | --- |\n| 1 | 2 | 3 |\n\n```rust\nlet x = 1;\n```\n",
    )
    .unwrap();
    let rendered = build(&md, None, None).unwrap();
    let prepared_md = prepare(&rendered);
    assert!(prepared_md
        .contains("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">"));
    assert!(!prepared_md.contains("data-sikemux-auto"));
    assert!(prepared_md.contains("@media (max-width:640px)"));
    assert!(prepared_md.contains(".md-table-wrap{margin:1.35em 0;max-width:100%;overflow-x:auto"));
    assert!(prepared_md.contains("img,svg,video{max-width:100%;height:auto"));

    let missing_vp = prepare(
        "<!doctype html><html><head><title>Plain</title></head><body><p>Hi</p></body></html>",
    );
    assert!(missing_vp.contains("data-sikemux-auto"));

    let custom_vp = prepare(
        "<!doctype html><html><head><meta name=viewport content=\"width=device-width, initial-scale=1\"></head><body><p>Hi</p></body></html>",
    );
    assert!(!custom_vp.contains("data-sikemux-auto"));
    // Base @layer sikemux must not inject a synthetic summary::before flex item that collides with
    // custom summary { display: flex; justify-content: space-between } layouts.
    assert!(custom_vp
        .contains("summary{cursor:pointer;font-weight:500;text-align:left;user-select:none}"));
    assert!(!custom_vp.contains("summary::before"));
    assert!(prepared_md.contains("summary{position:relative;display:block;padding-left:18px;line-height:1.55;text-align:left;"));
}

#[test]
fn internal_page_url_matches_loopback_shares_and_excludes_dev_servers_and_external_sites() {
    for internal in [
        "http://127.0.0.1:54321/72f8d15b37dc49a18e05e89abcdef012/caa94d955d1b41af97d9ce4ccf0daba9.html",
        "http://127.0.0.1:54321/72f8d15b37dc49a18e05e89abcdef012/caa94d955d1b41af97d9ce4ccf0daba9.html.zst",
        "http://127.0.0.1:54321/72f8d15b37dc49a18e05e89abcdef012/preview-chief.html",
        "http://127.0.0.1/72f8d15b37dc49a18e05e89abcdef012/index.html",
        "http://localhost:54321/72f8d15b37dc49a18e05e89abcdef012/index.html",
        "file:///tmp/pages/caa94d955d1b41af97d9ce4ccf0daba9.html",
    ] {
        assert!(is_internal_page_url(internal), "expected internal: {internal}");
    }
    for external in [
        "https://example.com/dashboard",
        "https://127.0.0.1:8443/72f8d15b37dc49a18e05e89abcdef012/index.html",
        "http://localhost:5173/cart.html",
        "http://127.0.0.1:3000/",
        "http://127.0.0.1:8080/items/72f8d15b37dc49a18e05e89abcdef012",
        "about:blank",
        "",
    ] {
        assert!(
            !is_internal_page_url(external),
            "expected external: {external}"
        );
    }
}

const KISHORE_FLOWCHART: &str = r#"flowchart LR
    Req["Anyone or Columbus"] --> Work["@Chief + Subagents (Research / Prototypes / Build)"]
    Work --> Gate["Group Ask (@Product or @Engineering, quorum=1)"]
    Gate -->|"1st Yes settles all"| Work
    Gate -->|"Later"| Park["Park (Backlog)"]
    Gate -.->|"30m idle"| SLA["Teams/Slack Nudge"]
    Gate -.->|"cc"| FYI["Quiet FYI Card"]
    Work -.->|"Done + Proof"| Done["Requester Ping"]
"#;

#[test]
fn markdown_mermaid_renders_flowchart_as_inline_svg() {
    let md = format!("# Routing\n\n```mermaid\n{KISHORE_FLOWCHART}```\n");
    let html = crate::markdown_page::render(&md);
    let body = html.split_once("<main class=\"md-doc\">").unwrap().1;

    assert!(
        body.contains(
            "<figure class=\"md-mermaid md-mermaid-svg md-mermaid-wide md-mermaid-light\"><svg "
        ),
        "{body}"
    );
    assert!(body.contains(
        "<figure class=\"md-mermaid md-mermaid-svg md-mermaid-wide md-mermaid-dark\"><svg "
    ));
    assert!(!body.contains("<pre><code class=\"language-mermaid\">"));
    assert!(body.contains("Anyone or Columbus"));
    assert!(body.contains("@Chief + Subagents (Research / Prototypes / Build)"));
    assert!(body.contains("Group Ask (@Product or @Engineering, quorum=1)"));
    assert!(body.contains("1st Yes settles all"));
    assert!(body.contains("30m idle"));
    assert!(body.contains("Done + Proof"));
    assert!(body.contains("Requester Ping"));
    // No frontmatter theme: both palettes are drawn and <html> carries no theme.
    assert!(body.contains("#18181b"));
    assert!(body.contains("#f4f4f5"));
    assert!(body.contains("#e7e5ef"));
    assert!(html.contains("<html lang=\"en\" data-sikemux-raw>"));
}

#[test]
fn markdown_mermaid_dark_frontmatter_uses_dark_palette() {
    let md =
        format!("---\ntitle: Dark Flow\ntheme: dark\n---\n\n```mermaid\n{KISHORE_FLOWCHART}```\n");
    let html = crate::markdown_page::render(&md);
    let body = html.split_once("<main class=\"md-doc\">").unwrap().1;

    assert!(html.contains("<html lang=\"en\" data-sikemux-raw data-theme=\"dark\">"));
    assert!(body.contains("<figure class=\"md-mermaid md-mermaid-svg md-mermaid-wide\"><svg "));
    assert!(!body.contains("<pre><code class=\"language-mermaid\">"));
    assert!(!body.contains("md-mermaid-light"));
    assert!(body.contains("#e7e5ef"));
    assert!(body.contains("#131316"));
    assert!(body.contains("#1b1b1f"));
}

#[test]
fn markdown_mermaid_invalid_source_falls_back_gracefully() {
    let md = "# Broken\n\n```mermaid\nnotADiagramType %%%\n    ??? -> !!!\n```\n";
    let html = crate::markdown_page::render(md);
    let body = html.split_once("<main class=\"md-doc\">").unwrap().1;

    assert!(
        body.contains(
            "<figure class=\"md-mermaid\"><figcaption>Mermaid diagram</figcaption><pre><code class=\"language-mermaid\">"
        ),
        "{body}"
    );
    assert!(body.contains("notADiagramType %%%"));
    assert!(!body.contains("md-mermaid-svg"));
}

#[test]
fn markdown_mermaid_multiple_diagrams_scope_svg_ids() {
    let md = "---\ntheme: light\n---\n```mermaid\nflowchart LR\n    A --> B\n```\n\n```mermaid\nflowchart LR\n    C --> D\n```\n";
    let html = crate::markdown_page::render(md);
    let body = html.split_once("<main class=\"md-doc\">").unwrap().1;

    assert_eq!(
        body.matches("<figure class=\"md-mermaid md-mermaid-svg\"><svg ")
            .count(),
        2
    );
    assert!(body.contains("id=\"mmd-1-"));
    assert!(body.contains("url(#mmd-1-"));
    assert!(body.contains("id=\"mmd-2-"));
    assert!(body.contains("url(#mmd-2-"));
}

#[test]
fn publish_and_overwrite_md_renders_exact_workflow_flowchart_without_raw_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let pages_dir = dir.path().join("pages");
    let src_v1 = dir.path().join("fernhill-v1.md");
    let src_v2 = dir.path().join("fernhill-v2.md");

    let exact_v1 = r#"# Fernhill Workflow and Group Approvals

```mermaid
flowchart LR
    Req["Anyone or Columbus"] --> Work["@Chief + Subagents (Research / Prototypes / Build + Test)"]
    Work --> Gate["Group Ask (@Product or @Engineering, quorum=1)"]
    Gate -->|"1st Yes settles all"| Work
    Gate -->|"Later"| Park["Park (Backlog)"]
    Gate -.->|"30m idle"| SLA["Teams/Slack Nudge"]
    Gate -.->|"cc"| FYI["Quiet FYI Card"]
    Work -.->|"Done + Proof"| Done["Requester Ping"]
```
"#;
    let exact_v2 = r#"# Fernhill Workflow and Group Approvals

```mermaid
flowchart LR
    Req["Anyone or Columbus"] --> Work["@Chief + Subagents (Research / Prototype / Build)"]
    Work --> Gate["Group Ask (@Product or @Engineering, quorum=1)"]
    Gate -->|"1st Yes settles all"| Work
    Gate -->|"Later"| Park["Park (Backlog)"]
    Gate -.->|"30m idle"| SLA["Teams/Slack Nudge"]
    Gate -.->|"cc"| FYI["Quiet FYI Card"]
    Work -.->|"Done + Proof"| Done["Requester Ping"]
```
"#;
    std::fs::write(&src_v1, exact_v1).unwrap();
    std::fs::write(&src_v2, exact_v2).unwrap();

    let kept = publish(&pages_dir, &src_v1, "Fernhill Workflow").unwrap();
    let html_v1 = read_html(&pages_dir, &kept.id).unwrap();
    assert!(html_v1.contains("<svg "), "{html_v1}");
    assert!(!html_v1.contains("<figcaption>Mermaid diagram</figcaption>"));
    assert!(!html_v1.contains("<pre><code class=\"language-mermaid\">"));
    assert!(html_v1.contains("@Chief + Subagents (Research / Prototypes / Build + Test)"));

    let (title, changed) =
        overwrite(&pages_dir, &kept.id, &src_v2, Some("Fernhill Updated")).unwrap();
    assert_eq!(title, "Fernhill Updated");
    assert!(changed);
    let html_v2 = read_html(&pages_dir, &kept.id).unwrap();
    assert!(html_v2.contains("<svg "), "{html_v2}");
    assert!(!html_v2.contains("<figcaption>Mermaid diagram</figcaption>"));
    assert!(html_v2.contains("@Chief + Subagents (Research / Prototype / Build)"));
    assert_eq!(
        std::fs::read_to_string(source_file(&pages_dir, &kept.id)).unwrap(),
        src_v2.to_string_lossy()
    );
}

#[test]
fn build_report_inlines_large_local_jpegs_and_records_original_references() {
    use base64::Engine as _;

    let dir = tempfile::tempdir().unwrap();
    let shots = dir.path().join("shots");
    std::fs::create_dir_all(&shots).unwrap();

    let make_jpeg_payload = |size: usize, seed: u8| -> Vec<u8> {
        let mut bytes = vec![0u8; size];
        bytes[0] = 0xFF;
        bytes[1] = 0xD8;
        for (i, b) in bytes.iter_mut().enumerate().skip(2) {
            *b = seed.wrapping_add((i % 251) as u8);
        }
        bytes[size - 2] = 0xFF;
        bytes[size - 1] = 0xD9;
        bytes
    };

    let small_bytes = make_jpeg_payload(90 * 1024, 11);
    let mid_bytes = make_jpeg_payload(160 * 1024, 29);
    let large_bytes = make_jpeg_payload(320 * 1024, 53);
    std::fs::write(shots.join("card-90k.jpg"), &small_bytes).unwrap();
    std::fs::write(shots.join("card-160k.jpg"), &mid_bytes).unwrap();
    std::fs::write(shots.join("card-320k.jpg"), &large_bytes).unwrap();

    let source = dir.path().join("index.html");
    std::fs::write(
        &source,
        "<!doctype html><html><head><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"></head><body><img src=\"shots/card-90k.jpg\"><img src=\"shots/card-160k.jpg\"><img src=\"shots/card-320k.jpg\"></body></html>",
    )
    .unwrap();

    let built = build_report(&source, None, Some(&[dir.path()])).unwrap();
    assert_eq!(built.inlined_assets.len(), 3);

    for (reference, expected_bytes) in [
        ("shots/card-90k.jpg", &small_bytes),
        ("shots/card-160k.jpg", &mid_bytes),
        ("shots/card-320k.jpg", &large_bytes),
    ] {
        let encoded = format!(
            "data:image/jpeg;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(expected_bytes)
        );
        assert!(
            built.html.contains(&encoded),
            "expected {reference} ({} bytes) to be fully inlined",
            expected_bytes.len()
        );
        let asset = built
            .inlined_assets
            .iter()
            .find(|a| a.reference == reference)
            .unwrap_or_else(|| panic!("missing inlined asset metadata for {reference}"));
        assert_eq!(asset.data_len, encoded.len());
        let expected_prefix: String = encoded.chars().take(64).collect();
        assert_eq!(asset.data_prefix, expected_prefix);
    }
}

#[test]
fn markdown_remote_images_load_lazily_and_decode_asynchronously() {
    let dir = tempfile::tempdir().unwrap();
    let local_png = dir.path().join("local.png");
    std::fs::write(
        &local_png,
        [
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00,
            0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ],
    )
    .unwrap();
    let md = dir.path().join("report.md");
    std::fs::write(
        &md,
        "# Report\n\n![Remote](https://raw.githubusercontent.com/example/a.png \"Shot\")\n\n![Local](local.png)\n",
    )
    .unwrap();

    let built = build_report(&md, None, Some(&[dir.path()])).unwrap();
    assert!(
        built.html.contains(
            "<img src=\"https://raw.githubusercontent.com/example/a.png\" alt=\"Remote\" title=\"Shot\" loading=\"lazy\" decoding=\"async\">"
        ),
        "remote image should be lazy + async: {}",
        built.html
    );
    assert!(
        built.html.contains("<img src=\"data:image/png;base64,")
            && !built.html.contains("alt=\"Local\" loading=\"lazy\""),
        "inlined local image should stay eager: {}",
        built.html
    );
}
