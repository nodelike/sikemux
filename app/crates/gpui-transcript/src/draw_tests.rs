use super::*;
use crate::Markdown;
use serde_json::json;

fn chip(written: &str) -> Chip {
    Chip {
        written: SharedString::from(written.to_owned()),
        width: px(60.),
        draw: Rc::new(|_, _| div().into_any_element()),
    }
}

fn paragraph(inline: serde_json::Value) -> Rich {
    let doc = Markdown::new(&json!([{ "t": "p", "c": inline }]), 0);
    match doc.blocks()[0].flow() {
        [Piece::Text(rich)] => rich.clone(),
        other => panic!("expected a single text flow, got {} pieces", other.len()),
    }
}

#[test]
fn bare_inline_code_agent_mention_renders_as_chip_without_code_background() {
    let rich = paragraph(json!([
        { "t": "code", "v": "@Netero" },
        " is centering the content column across the ",
        { "t": "code", "v": "app.sikemux.com" },
        " Rail screens."
    ]));
    let chips = vec![chip("@Netero")];
    let found = chips_in(&rich, &chips, None);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0, 0..7);
    assert_eq!(found[0].1.written.as_ref(), "@Netero");

    let style = Style::default();
    let looks = hide_chip_words(highlights(&rich, None, &[], &style), &found);
    let netero = looks.iter().find(|(range, _)| *range == (0..7)).unwrap();
    assert_eq!(netero.1.background_color, None);
    let host = looks
        .iter()
        .find(|(range, _)| rich.text.get(range.clone()) == Some("app.sikemux.com"))
        .unwrap();
    assert_eq!(host.1.background_color, Some(style.mark_ground));
}

#[test]
fn styled_and_punctuated_inline_code_mentions_render_as_chips() {
    let rich = paragraph(json!([
        { "t": "strong", "c": [{ "t": "code", "v": "@Netero" }] },
        " and (",
        { "t": "code", "v": "@Setsuna" },
        ")/",
        { "t": "code", "v": "@Netero" },
        "'s change"
    ]));
    let chips = vec![chip("@Netero"), chip("@Setsuna")];
    let matched: Vec<&str> = chips_in(&rich, &chips, None)
        .into_iter()
        .filter_map(|(range, _)| rich.text.get(range))
        .collect();
    assert_eq!(matched, vec!["@Netero", "@Setsuna", "@Netero"]);
}

#[test]
fn real_code_spans_links_and_non_mentions_stay_code() {
    let rich = paragraph(json!([
        { "t": "code", "v": "email@Netero.com" },
        " ",
        { "t": "code", "v": "@Netero/pkg" },
        " ",
        { "t": "code", "v": "@scope/pkg" },
        " ",
        { "t": "code", "v": "let x = @Netero" },
        " ",
        { "t": "code", "v": "@Unknown" },
        " ",
        { "t": "a", "href": "https://example.com", "c": [{ "t": "code", "v": "@Netero" }] },
        " ",
        { "t": "code", "v": "+foo.rs" },
    ]));
    let chips = vec![chip("@Netero"), chip("+foo.rs")];
    assert!(chips_in(&rich, &chips, None).is_empty());
}

#[test]
fn multi_word_mentions_and_identifier_boundaries_match_cleanly() {
    let rich = paragraph(json!([
        "Ask @Chief on throne, (@Platform Eng)/@Robin's PR; ignore @Robin_2 @Robin-bot @Robin.com user_@Robin."
    ]));
    let chips = vec![
        chip("@Chief on throne"),
        chip("@Platform Eng"),
        chip("@Robin"),
    ];
    let matched: Vec<&str> = chips_in(&rich, &chips, None)
        .into_iter()
        .filter_map(|(range, _)| rich.text.get(range))
        .collect();
    assert_eq!(matched, vec!["@Chief on throne", "@Platform Eng", "@Robin"]);
}

#[gpui::test]
fn clipped_images_past_budget_do_not_oscillate_tall_preview(cx: &mut gpui::TestAppContext) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("sikemux-tall-img-{stamp}"));
    std::fs::create_dir_all(&dir).unwrap();
    let mut paths = Vec::new();
    for i in 0..8 {
        let path = dir.join(format!("pic-{i}.svg"));
        let svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 1000 1000\"><rect width=\"1000\" height=\"1000\" fill=\"#{:02x}4080\"/></svg>",
            20 + i * 25
        );
        std::fs::write(&path, svg).unwrap();
        paths.push(path);
    }

    // Each 1000x1000 SVG rasterizes at 2x (2000x2000 = 32 MB with texture), so 2+ exceed budget.
    cx.update(|cx| cx.set_decoded_image_budget(40 * 1024 * 1024));

    let mut blocks = vec![
        json!({
            "t": "div",
            "align": "center",
            "c": [
                { "t": "p", "c": [{ "t": "img", "src": "0", "alt": "top" }] },
                { "t": "p", "c": ["Hero subtitle"] },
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
                    { "t": "img", "src": "2", "alt": "a" },
                    { "t": "img", "src": "3", "alt": "b" },
                    { "t": "img", "src": "4", "alt": "c" }
                ]
            }]
        }),
    ];
    for i in 5..8 {
        blocks.push(json!({ "t": "h", "l": 3, "c": [format!("Feature {i}")] }));
        blocks.push(json!({ "t": "p", "c": [{ "t": "img", "src": format!("{i}"), "alt": "f" }] }));
    }
    for i in 0..6 {
        blocks.push(json!({ "t": "p", "c": [format!("Trailing paragraph {i}")] }));
    }
    let doc = Rc::new(Markdown::new(&json!(blocks), 0));
    let renders = Arc::new(AtomicUsize::new(0));

    struct Preview {
        doc: Rc<Markdown>,
        select: crate::DocSelect,
        scroll: ScrollHandle,
        paths: Vec<std::path::PathBuf>,
        renders: Arc<AtomicUsize>,
    }

    impl gpui::Render for Preview {
        fn render(
            &mut self,
            window: &mut Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let count = self.renders.fetch_add(1, Ordering::Relaxed);
            assert!(count < 40, "render loop did not settle (renders={count})");
            let paths = self.paths.clone();
            let style = Rc::new(Style {
                image: Some(Rc::new(move |pic: &Picture, _, _, _| {
                    let ix: usize = pic.src.parse().unwrap();
                    LazyImage {
                        resource: Resource::Path(Arc::from(paths[ix].as_path())),
                        explicit: (
                            pic.width.map(|w| px(w as f32)),
                            pic.height.map(|h| px(h as f32)),
                        ),
                    }
                    .into_any_element()
                })),
                gap: px(14.),
                ..Style::default()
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
            select: crate::DocSelect::default(),
            scroll: ScrollHandle::new(),
            paths,
            renders,
        }
    });
    cx.simulate_resize(size(px(1200.), px(900.)));
    cx.run_until_parked();

    let scroll = preview.read_with(cx, |p, _| p.scroll.clone());
    let initial_max = scroll.max_offset().y;
    assert!(initial_max > px(0.));

    // Scroll partway into Block 0 / Block 2 (clipped images both above and below the viewport).
    scroll.set_offset(point(px(0.), px(-900.)));
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();

    let settled = scroll.max_offset().y;
    for _ in 0..6 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        assert_eq!(
            scroll.max_offset().y,
            settled,
            "max scroll height oscillated across frames"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn editorial_heading_keeps_exact_case_and_zero_tracking_on_chips_paths_and_code() {
    let doc = Markdown::new(
        &json!([{
            "t": "h",
            "l": 3,
            "c": [
                "1. OpenCode Mobile (",
                { "t": "code", "v": "@Chiaotzu" },
                " checked both X posts + pulled ",
                {
                    "t": "path",
                    "href": "~/proj/pers/harnesses/opencode",
                    "c": [{ "t": "code", "v": "~/proj/pers/harnesses/opencode" }]
                },
                " and ",
                { "t": "path", "href": "src/MyFile.rs", "c": ["src/MyFile.rs"] },
                " via ",
                { "t": "code", "v": "camelCaseFn" },
                " ",
                { "t": "a", "href": "https://example.com/MyRepo", "c": ["https://example.com/MyRepo"] },
                " ",
                { "t": "a", "href": "https://example.com", "c": ["see docs"] },
                ")"
            ]
        }]),
        0,
    );
    let rich = match doc.blocks()[0].flow() {
        [Piece::Text(rich)] => rich.clone(),
        other => panic!("expected a single text flow, got {} pieces", other.len()),
    };
    let chips = chips_in(&rich, &[chip("@Chiaotzu")], None);
    let files = vec![(
        rich.paths[0].0.clone(),
        rich.paths[0].1.clone(),
        FileKind::Folder,
    )];
    let literal = literal_ranges(&rich, &chips, &files);
    let words = rich.text.clone();
    assert_eq!(
        words.as_ref(),
        "OpenCode Mobile (@Chiaotzu checked both X posts + pulled ~/proj/pers/harnesses/opencode and src/MyFile.rs via camelCaseFn https://example.com/MyRepo see docs)"
    );

    let style = Style {
        editorial: true,
        ..Style::default()
    };
    let looks = hide_chip_words(highlights(&rich, None, &[], &style), &chips);
    let mono: Vec<Range<usize>> = rich
        .marks
        .iter()
        .filter(|(range, marks)| {
            marks.has(Marks::CODE) && !chips.iter().any(|(chip, _)| overlap(chip, range))
        })
        .map(|(range, _)| range.clone())
        .collect();

    for tracking in [-0.01, -0.015] {
        let base = TextStyle {
            font_weight: FontWeight::SEMIBOLD,
            letter_spacing: LetterSpacing(tracking),
            ..TextStyle::default()
        };
        let runs = build_runs(&words, &base, &looks, &mono, &style.mono.family, &literal);
        let mut offset = 0;
        for run in &runs {
            let slice = words.get(offset..offset + run.len).unwrap_or_default();
            offset += run.len;
            let expected = if matches!(
                slice,
                "@Chiaotzu"
                    | "~/proj/pers/harnesses/opencode"
                    | "src/MyFile.rs"
                    | "camelCaseFn"
                    | "https://example.com/MyRepo"
            ) {
                0.
            } else {
                tracking
            };
            assert_eq!(
                run.font.letter_spacing.0, expected,
                "unexpected letter_spacing on run {slice:?}"
            );
        }
        assert_eq!(offset, words.len());
    }
}

#[test]
fn h3_section_number_and_trailing_aside() {
    let heading = |c: serde_json::Value| {
        let doc = Markdown::new(&json!([{ "t": "h", "l": 3, "c": c }]), 0);
        let block = doc.blocks()[0].clone();
        let rich = match block.flow() {
            [Piece::Text(rich)] => rich.clone(),
            other => panic!("expected one text, got {} pieces", other.len()),
        };
        (block.section_number().map(|(n, _)| n), rich)
    };
    let (number, rich) = heading(json!([
        "3. Run ",
        { "t": "code", "v": "oMLX" },
        " locally ",
        { "t": "em", "c": ["(Highest leverage, start first)"] }
    ]));
    assert_eq!(number, Some(3));
    assert_eq!(
        rich.text.as_ref(),
        "Run oMLX locally (Highest leverage, start first)"
    );
    let aside = trailing_aside(&rich).expect("aside");
    assert_eq!(
        rich.text.get(aside),
        Some("(Highest leverage, start first)")
    );

    assert_eq!(heading(json!(["12. Ship"])).0, Some(12));
    assert_eq!(heading(json!(["2.0 release"])).0, None);
    assert_eq!(heading(json!(["2026. A year"])).0, None);
    assert_eq!(heading(json!(["1.5x faster"])).0, None);
    let (number, rich) = heading(json!(["Plain title"]));
    assert_eq!((number, rich.text.as_ref()), (None, "Plain title"));
    assert!(trailing_aside(&rich).is_none());
    let (_, rich) = heading(json!([{ "t": "em", "c": ["All italic"] }]));
    assert!(trailing_aside(&rich).is_none());
}

#[gpui::test]
fn h3_heading_chip_has_no_trailing_tracking_gap_and_isolated_text_style(
    cx: &mut gpui::TestAppContext,
) {
    let doc = Rc::new(Markdown::new(
        &json!([{
            "t": "h",
            "l": 3,
            "c": [
                "1. OpenCode Mobile (",
                { "t": "code", "v": "@Chiaotzu" },
                " checked both X posts + pulled ",
                {
                    "t": "path",
                    "href": "~/proj/pers/harnesses/opencode",
                    "c": [{ "t": "code", "v": "~/proj/pers/harnesses/opencode" }]
                },
                ")"
            ]
        }]),
        0,
    ));
    let chip_text_style: Rc<RefCell<Option<TextStyle>>> = Rc::new(RefCell::new(None));
    let chip_width = px(80.);

    struct HeadingView {
        doc: Rc<Markdown>,
        select: crate::DocSelect,
        chip_width: Pixels,
        chip_text_style: Rc<RefCell<Option<TextStyle>>>,
    }

    impl gpui::Render for HeadingView {
        fn render(
            &mut self,
            window: &mut Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let style_slot = self.chip_text_style.clone();
            let style = Rc::new(Style {
                editorial: true,
                chips: Rc::from([Chip {
                    written: "@Chiaotzu".into(),
                    width: self.chip_width,
                    draw: Rc::new(move |_, _| {
                        let style_slot = style_slot.clone();
                        canvas(
                            move |_, window, _| {
                                *style_slot.borrow_mut() = Some(window.text_style());
                            },
                            |_, (), _, _| {},
                        )
                        .size_full()
                        .into_any_element()
                    }),
                }]),
                ..Style::default()
            });
            let pen = self.select.pen(style, &self.doc, None);
            div()
                .w(px(900.))
                .child(pen.markdown("doc", &self.doc, window, cx))
        }
    }

    let (view, cx) = cx.add_window_view({
        let chip_text_style = chip_text_style.clone();
        move |_, _| HeadingView {
            doc,
            select: crate::DocSelect::default(),
            chip_width,
            chip_text_style,
        }
    });
    cx.simulate_resize(size(px(900.), px(200.)));
    cx.run_until_parked();

    let captured = chip_text_style
        .borrow()
        .clone()
        .expect("chip should prepaint inside H3");
    assert_eq!(captured.letter_spacing.0, 0.);
    assert_eq!(captured.font_weight, FontWeight::NORMAL);
    assert_eq!(captured.font_style, FontStyle::Normal);

    let (gap_start, after_chip) = view.read_with(cx, |view, _| {
        let shown = view.select.shown.borrow();
        let heading = shown.first().expect("heading text layout recorded");
        let rich = match view.doc.blocks()[0].flow() {
            [Piece::Text(rich)] => rich,
            _ => panic!("expected heading text"),
        };
        let start = rich.text.find("@Chiaotzu").expect("chip start");
        let end = start + "@Chiaotzu".len();
        (
            heading.layout.gap_origin(start).expect("chip gap origin"),
            heading
                .layout
                .position_for_index(end)
                .expect("position right after hidden chip"),
        )
    });
    let hidden_run_width = after_chip.x - (gap_start.x + chip_width);
    assert!(
        hidden_run_width < px(2.),
        "hidden chip run should not add spurious letter-spacing width, got {hidden_run_width:?}"
    );
}

#[gpui::test]
fn ordered_list_markers_do_not_wrap_when_scaled_or_wide(cx: &mut gpui::TestAppContext) {
    struct ListView {
        doc: Rc<Markdown>,
        style: Rc<Style>,
        select: crate::DocSelect,
    }

    impl gpui::Render for ListView {
        fn render(
            &mut self,
            window: &mut Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let pen = self.select.pen(self.style.clone(), &self.doc, None);
            div()
                .w(px(600.))
                .child(pen.markdown("doc", &self.doc, window, cx))
        }
    }

    let cases = [
        (
            "editorial_scaled_12",
            12usize,
            Rc::new(
                Style {
                    editorial: true,
                    ..Style::default()
                }
                .scaled(2.0),
            ),
        ),
        (
            "editorial_100",
            100usize,
            Rc::new(Style {
                editorial: true,
                ..Style::default()
            }),
        ),
        (
            "plain_scaled_12",
            12usize,
            Rc::new(Style::default().scaled(2.0)),
        ),
    ];

    for (label, count, style) in cases {
        let items: Vec<_> = (1..=count)
            .map(|n| json!({ "t": "li", "c": [format!("Item {n}")] }))
            .collect();
        let doc = Rc::new(Markdown::new(
            &json!([{ "t": "ol", "start": 1, "c": items }]),
            0,
        ));
        let line_height = style.text_size * style.line_height;

        let (view, cx) = cx.add_window_view({
            let style = style.clone();
            move |_, _| ListView {
                doc,
                style,
                select: crate::DocSelect::default(),
            }
        });
        cx.simulate_resize(size(px(600.), px(4000.)));
        cx.run_until_parked();

        view.read_with(cx, |view, _| {
            let shown = view.select.shown.borrow();
            assert_eq!(shown.len(), count, "{label}: expected one text layout per item");
            let marker_col_w = shown[0].layout.bounds().left();
            assert!(
                marker_col_w > px(22.),
                "{label}: marker column should widen beyond 22px, got {marker_col_w:?}"
            );
            for pair in shown.windows(2) {
                let step = pair[1].layout.bounds().top() - pair[0].layout.bounds().top();
                assert!(
                    step < line_height * 1.6,
                    "{label}: marker wrapped onto a second line (step={step:?}, line_height={line_height:?})"
                );
            }
        });
    }
}
