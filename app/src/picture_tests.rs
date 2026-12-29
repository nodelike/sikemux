use super::*;
use gpui_kit::{point, Render, ScrollHandle, StatefulInteractiveElement, TestAppContext};
use gpui_transcript::{DocSelect, Markdown, Picture as MdPicture, Style as TranscriptStyle};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn fit_picture_size_preserves_aspect_ratio_and_explicit_dimensions() {
    let wide = Some(size(px(1720.), px(986.)));
    let fitted = fit_picture_size((None, None), wide, Some(px(804.)));
    assert_eq!(fitted.width, px(804.));
    assert!((f32::from(fitted.height) - 460.89767).abs() < 0.1);

    let icon = fit_picture_size((Some(px(32.)), Some(px(32.))), None, Some(px(804.)));
    assert_eq!(icon, size(px(32.), px(32.)));

    let wordmark = fit_picture_size(
        (Some(px(240.)), None),
        Some(size(px(758.), px(157.))),
        Some(px(804.)),
    );
    assert_eq!(wordmark.width, px(240.));
    assert!((f32::from(wordmark.height) - 49.70976).abs() < 0.1);
}

#[gpui::test]
fn fitted_view_does_not_thrash_past_image_budget(cx: &mut TestAppContext) {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("sikemux-fitted-pic-{stamp}"));
    std::fs::create_dir_all(&dir).unwrap();
    let mut paths = Vec::new();
    for i in 0..6 {
        let path = dir.join(format!("big-{i}.svg"));
        let svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 1000 1000\"><rect width=\"1000\" height=\"1000\" fill=\"#{:02x}3070\"/></svg>",
            20 + i * 35
        );
        std::fs::write(&path, svg).unwrap();
        paths.push(path);
    }

    cx.update(|cx| cx.set_decoded_image_budget(40 * 1024 * 1024));

    let mut blocks = vec![
        json!({
            "t": "div",
            "align": "center",
            "c": [
                { "t": "p", "c": [{ "t": "img", "src": "0", "alt": "lockup", "width": 240 }] },
                { "t": "p", "c": [{ "t": "img", "src": "1", "alt": "hero" }] }
            ]
        }),
        json!({ "t": "h", "l": 2, "c": ["Every agent you already pay for"] }),
        json!({
            "t": "div",
            "align": "center",
            "c": [{
                "t": "p",
                "c": [
                    { "t": "img", "src": "2", "alt": "a", "width": 32, "height": 32 },
                    { "t": "img", "src": "3", "alt": "b" }
                ]
            }]
        }),
        json!({ "t": "p", "c": [{ "t": "img", "src": "4", "alt": "c" }] }),
        json!({ "t": "p", "c": [{ "t": "img", "src": "5", "alt": "d" }] }),
    ];
    for i in 0..8 {
        blocks.push(json!({ "t": "p", "c": [format!("Body {i}")] }));
    }
    let doc = Rc::new(Markdown::new(&json!(blocks), 0));
    let renders = Arc::new(AtomicUsize::new(0));

    struct Preview {
        doc: Rc<Markdown>,
        select: DocSelect,
        scroll: ScrollHandle,
        paths: Vec<PathBuf>,
        renders: Arc<AtomicUsize>,
    }

    impl Render for Preview {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let count = self.renders.fetch_add(1, Ordering::Relaxed);
            assert!(count < 40, "preview failed to settle (renders={count})");
            let paths = self.paths.clone();
            let style = Rc::new(TranscriptStyle {
                image: Some(Rc::new(move |pic: &MdPicture, _, _, _| {
                    let ix: usize = pic.src.parse().unwrap();
                    let explicit = (
                        pic.width.map(|w| px(w as f32)),
                        pic.height.map(|h| px(h as f32)),
                    );
                    Picture::File(paths[ix].clone())
                        .fitted_view(px(860.), explicit, || div().into_any_element())
                })),
                gap: px(14.),
                ..TranscriptStyle::default()
            });
            let pen = self.select.pen(style, &self.doc, None);
            div()
                .id("pages")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .child(
                    div()
                        .mx_auto()
                        .max_w(px(860.))
                        .px(px(28.))
                        .py(px(24.))
                        .child(pen.markdown("doc", &self.doc, window, cx)),
                )
        }
    }

    let (preview, cx) = cx.add_window_view({
        let (paths, renders) = (paths.clone(), renders.clone());
        move |_, _| Preview {
            doc,
            select: DocSelect::default(),
            scroll: ScrollHandle::new(),
            paths,
            renders,
        }
    });
    cx.simulate_resize(size(px(1200.), px(900.)));
    cx.run_until_parked();

    let scroll = preview.read_with(cx, |p, _| p.scroll.clone());
    scroll.set_offset(point(px(0.), px(-700.)));
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();

    let settled = scroll.max_offset().y;
    assert!(settled > px(0.));
    for _ in 0..6 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        assert_eq!(scroll.max_offset().y, settled);
    }

    let _ = std::fs::remove_dir_all(&dir);
}

struct Shot {
    id: String,
    picture: Option<PathBuf>,
    pair: Option<Rc<Markdown>>,
}

impl gpui_transcript::Row for Shot {
    fn id(&self) -> &str {
        &self.id
    }
}

struct Reader(gpui_kit::Entity<gpui_transcript::Transcript<Shot>>);

impl Render for Reader {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

/// Scrolling up through a chat whose agent had put screenshots in its replies, alone or
/// side by side in its text, jumped the view as each screenshot came in from the top.
#[gpui::test]
fn scrolling_up_past_screenshots_moves_the_view_by_the_swipe_alone(cx: &mut TestAppContext) {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    cx.update(|cx| {
        gpui_kit::init(cx);
        theme::install(cx);
    });
    let dir = std::env::temp_dir().join(format!("sikemux-scroll-shots-{stamp}"));
    std::fs::create_dir_all(&dir).unwrap();
    let count = 40;
    let shot = |name: String, width, height, ix: usize| {
        let shot = dir.join(name);
        image::RgbaImage::from_pixel(width, height, image::Rgba([ix as u8, 60, 90, 255]))
            .save(&shot)
            .unwrap();
        shot.to_string_lossy().into_owned()
    };
    let rows = (0..count)
        .map(|ix| Shot {
            id: format!("row {ix}"),
            picture: (ix % 4 == 1)
                .then(|| PathBuf::from(shot(format!("screenshot {ix}.png"), 1440, 900, ix))),
            pair: (ix % 4 == 3).then(|| {
                let desktop = shot(format!("desktop {ix}.png"), 1440, 900, ix);
                let phone = shot(format!("phone {ix}.png"), 390, 844, ix);
                Rc::new(Markdown::new(
                    &json!([{ "t": "p", "c": [
                        { "t": "img", "src": desktop, "alt": "desktop" },
                        { "t": "img", "src": phone, "alt": "phone" },
                    ] }]),
                    0,
                ))
            }),
        })
        .collect();
    let strip = Rc::new(TranscriptStyle {
        image: Some(Rc::new(|pic: &MdPicture, _, _, cx| {
            tile(
                pic.src.clone(),
                Picture::File(PathBuf::from(pic.src.as_ref())),
                WeakEntity::new_invalid(),
                None,
                cx,
            )
        })),
        picture_size: Some(Rc::new(|pic: &MdPicture, cx| {
            Picture::File(PathBuf::from(pic.src.as_ref())).natural(cx)
        })),
        ..TranscriptStyle::default()
    });
    let draw = move |rows: &[Shot],
                     ix: usize,
                     pen: &gpui_transcript::Pen,
                     window: &mut Window,
                     cx: &mut App| {
        let Some(row) = rows.get(ix) else {
            return div().into_any_element();
        };
        div()
            .w_full()
            .debug_selector(|| row.id.clone())
            .child(div().h(px(60. + (ix % 3) as f32 * 25.)))
            .children(
                row.pair
                    .as_ref()
                    .map(|pair| pen.markdown_with(&strip, row.id.clone(), pair, window, cx)),
            )
            .children(row.picture.clone().map(|path| {
                thumb(
                    SharedString::from(row.id.clone()),
                    Picture::File(path),
                    px(620.),
                    px(440.),
                    WeakEntity::new_invalid(),
                    Hsla::default(),
                    None,
                    cx,
                )
            }))
            .into_any_element()
    };
    let transcript = gpui_kit::AppContext::new(cx, |cx| {
        gpui_transcript::Transcript::new(rows, Rc::new(TranscriptStyle::default()), draw, cx)
    });
    let (_, cx) = cx.add_window_view(|_, _| Reader(transcript));
    cx.simulate_resize(size(px(800.), px(600.)));
    cx.run_until_parked();

    let names: Vec<&'static str> = (0..count)
        .map(|ix| &*Box::leak(format!("row {ix}").into_boxed_str()))
        .collect();
    let tops = |cx: &mut gpui_kit::VisualTestContext| {
        names
            .iter()
            .enumerate()
            .filter_map(|(ix, name)| {
                let bounds = cx.debug_bounds(name)?;
                Some((ix, bounds.top(), bounds.bottom()))
            })
            .collect::<Vec<_>>()
    };
    let step = px(23.);
    let at_top =
        |tops: &[(usize, Pixels, Pixels)]| tops.iter().any(|(ix, top, _)| *ix == 0 && *top > -step);
    for swipe in 0..800 {
        let before = tops(cx);
        if at_top(&before) {
            break;
        }
        cx.simulate_event(gpui_kit::ScrollEvent {
            position: point(px(400.), px(300.)),
            delta: gpui_kit::ScrollDelta::Pixels(point(px(0.), step)),
            touch_phase: gpui_kit::TouchPhase::Moved,
            ..Default::default()
        });
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let after = tops(cx);
        let watched = before
            .iter()
            .filter(|(_, top, bottom)| *top >= px(0.) && *bottom <= px(600.))
            .find_map(|(ix, top, _)| {
                let (_, now, _) = after.iter().find(|(shown, _, _)| shown == ix)?;
                Some((*ix, *top, *now))
            });
        if let Some((ix, top, now)) = watched {
            assert_eq!(
                now - top,
                step,
                "swipe {swipe} moved row {ix} from {top:?} to {now:?}"
            );
        }
    }
    assert!(at_top(&tops(cx)));

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn media_reply_overlay_click_stops_propagation_to_tile(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::theme::install(cx);
    });
    let replied = Arc::new(AtomicUsize::new(0));
    let expanded = Arc::new(AtomicUsize::new(0));

    struct TileProbe {
        replied: Arc<AtomicUsize>,
        expanded: Arc<AtomicUsize>,
    }

    impl Render for TileProbe {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let t = theme::Tokens::get(cx).clone();
            let replied = self.replied.clone();
            let expanded = self.expanded.clone();
            let group = SharedString::from("probe-tile");
            let reply = MediaReply {
                id: SharedString::from("probe-reply"),
                chosen: true,
                on_click: Rc::new(move |_, _| {
                    replied.fetch_add(1, Ordering::Relaxed);
                }),
            };
            div()
                .id("tile-parent")
                .group(group.clone())
                .relative()
                .w(px(240.))
                .h(px(160.))
                .clicks(move |_, _, _| {
                    expanded.fetch_add(1, Ordering::Relaxed);
                })
                .child(overlay_actions(group, Some(reply), true, false, &t))
        }
    }

    let (_, cx) = cx.add_window_view(|_, _| TileProbe {
        replied: replied.clone(),
        expanded: expanded.clone(),
    });
    cx.simulate_resize(size(px(300.), px(220.)));
    cx.run_until_parked();

    // Top-right overlay pill is inset 8px from right (240 - 8 = 232), width = 26 + 1 + 26 = 53,
    // so Reply button spans x in [179..205], y in [8..34].
    cx.simulate_click(point(px(192.), px(21.)), gpui_kit::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        replied.load(Ordering::Relaxed),
        1,
        "reply button should fire"
    );
    assert_eq!(
        expanded.load(Ordering::Relaxed),
        0,
        "clicking Reply must not trigger tile lightbox/expand"
    );

    // Clicking the tile body opens the lightbox/expand handler.
    cx.simulate_click(point(px(60.), px(80.)), gpui_kit::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(expanded.load(Ordering::Relaxed), 1);
}

#[test]
fn sharp_raster_preserves_thin_vertical_stems_at_1x_and_2x() {
    assert_eq!(target_size(512, 512, 14, true), Some((14, 14)));
    assert_eq!(target_size(600, 200, 14, true), Some((42, 14)));
    assert_eq!(target_size(600, 200, 14, false), Some((14, 5)));
    assert_eq!(target_size(16, 16, 28, false), None);

    // Reproduce a 512x512 mark whose 30px vertical stems sit at x=130..160 and x=352..382,
    // completely between 14px bilinear sample centers (128.0 / 164.57 and 347.43 / 384.0).
    let mut canvas = image::RgbaImage::new(512, 512);
    for y in 96..416 {
        for x in (130..160).chain(352..382) {
            canvas.put_pixel(x, y, image::Rgba([255, 255, 255, 255]));
        }
    }
    let mut encoded = Vec::new();
    image::DynamicImage::ImageRgba8(canvas)
        .write_to(
            &mut std::io::Cursor::new(&mut encoded),
            image::ImageFormat::Png,
        )
        .unwrap();

    for side in [14u32, 28u32] {
        let rendered =
            render_raster_at(&encoded, Some(image::ImageFormat::Png), side, true).unwrap();
        assert_eq!(
            rendered.size(0),
            size(DevicePixels(side as i32), DevicePixels(side as i32))
        );
        let bytes = rendered.as_bytes(0).unwrap();
        let row = (side / 2) as usize;
        let pixel = |col: usize| {
            let i = (row * side as usize + col) * 4;
            (bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]) // BGRA
        };
        let half = (side / 2) as usize;
        let left_peak = (0..half).map(&pixel).max_by_key(|p| p.3).unwrap();
        let right_peak = (half..side as usize)
            .map(pixel)
            .max_by_key(|p| p.3)
            .unwrap();
        for (label, peak) in [("left", left_peak), ("right", right_peak)] {
            assert!(
                peak.3 >= 100,
                "{label} vertical stem vanished at {side}px: bgra={peak:?}"
            );
            assert!(
                peak.0 >= 245 && peak.1 >= 245 && peak.2 >= 245,
                "{label} stem suffered dark-alpha fringing at {side}px: bgra={peak:?}"
            );
        }
    }
}

#[test]
fn org_logos_retries_transient_miss_instead_of_permanently_caching_none() {
    use sikemux_view::device::{AccountOrg, OrgRole};

    let org = AccountOrg {
        id: "srv_aae0550a1b664088/org_swishx".into(),
        name: "SwishX".into(),
        role: OrgRole::Member,
        active: true,
        preview: false,
        hidden: false,
        logo: Some("8ca15963-d1ba-4590-892e-db18bce7fac1".into()),
    };
    let logo_id = "8ca15963-d1ba-4590-892e-db18bce7fac1";
    let start = Instant::now();
    let mut logos = OrgLogos::default();

    assert_eq!(
        logos.follow_at(std::slice::from_ref(&org), start),
        vec![logo_id]
    );
    // Transient RPC error / missing file on core schedules a retry instead of Ready(None).
    assert_eq!(
        logos.retry_later_at(logo_id, start),
        Some(Duration::from_secs(2))
    );
    assert!(
        logos
            .follow_at(std::slice::from_ref(&org), start + Duration::from_secs(1))
            .is_empty(),
        "must not spin before retry backoff elapses"
    );
    assert_eq!(
        logos.follow_at(std::slice::from_ref(&org), start + Duration::from_secs(2)),
        vec![logo_id],
        "must retry after backoff elapses"
    );

    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        4,
        4,
        image::Rgba([20, 120, 220, 255]),
    ))
    .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
    .unwrap();
    let image = Arc::new(Image::from_bytes(ImageFormat::Png, png));
    assert!(logos.finish(logo_id, Some(OrgLogo::new(image))));
    assert!(logos.logo(&org.id).is_some());
    assert!(logos
        .follow_at(&[org], start + Duration::from_secs(120))
        .is_empty());
}

#[test]
fn org_logos_resolves_project_link_logo_for_removed_server_without_duplicate_fetch() {
    use sikemux_view::device::{AccountOrg, OrgRole};

    let logo_id = "8ca15963-d1ba-4590-892e-db18bce7fac1";
    let active_org = AccountOrg {
        id: "srv_2a722a2712da58dc/b76b693f-80fb-4048-a6cb-335a6d71610f".into(),
        name: "SwishX".into(),
        role: OrgRole::Member,
        active: true,
        preview: false,
        hidden: false,
        logo: Some(logo_id.into()),
    };
    let old_org_id = "srv_aae0550a1b664088/b76b693f-80fb-4048-a6cb-335a6d71610f";
    let only_link_org_id = "srv_deadbeef00001111/org-legacy";
    let only_link_logo = "11111111-2222-3333-4444-555555555555";
    let project_logos = vec![
        (old_org_id.to_owned(), logo_id.to_owned()),
        (only_link_org_id.to_owned(), only_link_logo.to_owned()),
    ];

    let start = Instant::now();
    let mut logos = OrgLogos::default();
    let mut fetch =
        logos.follow_at_with_links(std::slice::from_ref(&active_org), &project_logos, start);
    fetch.sort();
    assert_eq!(
        fetch,
        vec![only_link_logo.to_owned(), logo_id.to_owned()],
        "shared logo ID must only be fetched once while removed-server-only logo still fetches"
    );

    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        4,
        4,
        image::Rgba([245, 110, 30, 255]),
    ))
    .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
    .unwrap();
    let image = Arc::new(Image::from_bytes(ImageFormat::Png, png));
    assert!(logos.finish(logo_id, Some(OrgLogo::new(image.clone()))));
    assert!(logos.finish(only_link_logo, Some(OrgLogo::new(image))));

    assert!(logos.logo(&active_org.id).is_some());
    assert!(
        logos.logo(old_org_id).is_some(),
        "revoked project on removed server must still render the SwishX mark via link.org_logo"
    );
    assert!(logos.logo(only_link_org_id).is_some());
}
