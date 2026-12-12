use super::*;
use crate::text::{display_width, grapheme_width};

#[test]
fn placeholder_cells_are_single_column_graphemes() {
    let span = placeholder_span(0x010203, 2, Color::Reset);
    assert_eq!(span.style.fg, Some(Color::Rgb(1, 2, 3)));
    assert_eq!(span.style.bg, Some(Color::Reset));
    assert_eq!(display_width(span.content.as_ref()), 2);
    assert_eq!(grapheme_width("\u{10EEEE}\u{0305}\u{0305}"), 1);
    assert_eq!(grapheme_width("\u{10EEEE}\u{0305}\u{030D}"), 1);

    let one = placeholder_span(7, 1, Color::Rgb(20, 20, 24));
    assert_eq!(display_width(one.content.as_ref()), 1);
    assert_eq!(one.style.fg, Some(Color::Rgb(0, 0, 7)));
    assert_eq!(one.style.bg, Some(Color::Rgb(20, 20, 24)));
}

#[test]
fn transmit_virtual_encodes_single_and_chunked_payloads() {
    let small = encode_transmit_virtual(42, b"pngbytes", 2, 1);
    let text = String::from_utf8_lossy(&small);
    assert!(text.starts_with("\x1b_Ga=t,f=100,i=42,q=2;"));
    assert!(text.ends_with("\x1b_Ga=p,U=1,i=42,c=2,r=1,q=2;\x1b\\"));
    assert!(!text.contains(",m=1"));

    let big_payload = vec![0xABu8; 5000];
    let chunked = encode_transmit_virtual(9, &big_payload, 2, 1);
    let chunked_text = String::from_utf8_lossy(&chunked);
    assert!(chunked_text.contains("\x1b_Ga=t,f=100,i=9,q=2,m=1;"));
    assert!(chunked_text.contains("\x1b_Gm=0;"));
    assert!(chunked_text.ends_with("\x1b_Ga=p,U=1,i=9,c=2,r=1,q=2;\x1b\\"));
}

#[test]
fn all_eleven_brand_svgs_rasterize_to_transparent_png() {
    let engine = GraphicsEngine::new(true, CellMetrics::from_cell_px(Some((18, 36))));
    for mark in BrandMark::ALL {
        let span = engine.brand_span(mark, true, Slot::Line, Color::Reset);
        assert!(span.is_some(), "brand {mark:?} failed to rasterize");
    }
    let uploaded = engine.take_pending();
    assert!(!uploaded.is_empty());

    // Second request for the same marks emits zero bytes (0 B/frame steady state).
    for mark in BrandMark::ALL {
        assert!(engine
            .brand_span(mark, true, Slot::Line, Color::Reset)
            .is_some());
    }
    assert!(engine.take_pending().is_empty());
}

#[test]
fn faces_pack_decodes_and_rasterizes_static_buddy() {
    let face = AgentFace {
        pack: "buddies".to_owned(),
        shape: "mochi".to_owned(),
        color: 0,
        view_box: "2 2 20 20".to_owned(),
    };
    let engine = GraphicsEngine::new(true, CellMetrics::from_cell_px(Some((18, 36))));
    let span = engine.buddy_span(&face, AgentGroup::Working, Slot::Line, Color::Reset);
    assert!(
        span.is_some(),
        "expected buddies.mochi static buddy to rasterize"
    );
    let bytes = engine.take_pending();
    assert!(String::from_utf8_lossy(&bytes).contains("a=p,U=1,i=1,c=2,r=1,q=2;"));

    // Steady state re-render emits 0 bytes.
    assert!(engine
        .buddy_span(&face, AgentGroup::Working, Slot::Line, Color::Reset)
        .is_some());
    assert!(engine.take_pending().is_empty());

    // Invalidate after SIGCONT re-transmits on next request.
    engine.invalidate_uploads();
    assert!(engine
        .buddy_span(&face, AgentGroup::Working, Slot::Line, Color::Reset)
        .is_some());
    assert!(!engine.take_pending().is_empty());
}

#[test]
fn cell_metrics_picks_aspect_matched_columns() {
    let tall = CellMetrics::from_cell_px(Some((18, 36)));
    assert_eq!(tall.icon_cols, 2);
    assert_eq!(tall.canvas_px(Slot::Line), (36, 36));
    assert_eq!(tall.canvas_px(Slot::Row), (54, 36));

    let square = CellMetrics::from_cell_px(Some((20, 24)));
    assert_eq!(square.icon_cols, 1);
    assert_eq!(square.canvas_px(Slot::Line), (20, 24));
    assert_eq!(square.canvas_px(Slot::Row), (20, 24));

    let small = CellMetrics::from_cell_px(Some((8, 16)));
    assert_eq!(small.icon_cols, 2);
    assert_eq!(small.canvas_px(Slot::Line), (16, 16));
}

#[test]
fn provider_mapping_distinguishes_omp_and_pi() {
    assert_eq!(BrandMark::from_provider("omp"), BrandMark::Omp);
    assert_eq!(BrandMark::from_provider("oh-my-pi"), BrandMark::Omp);
    assert_eq!(BrandMark::from_provider("pi"), BrandMark::Pi);
    assert_eq!(BrandMark::from_provider("claude"), BrandMark::Claude);
    assert_eq!(
        BrandMark::from_provider("antigravity"),
        BrandMark::Antigravity
    );
    assert_eq!(BrandMark::from_provider("codex"), BrandMark::Codex);
}

#[test]
fn full_frame_with_kitty_graphics_uploads_once_and_zero_steady_state() {
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    let mut state = crate::demo::demo_state();
    state.graphics = GraphicsEngine::new(true, CellMetrics::from_cell_px(Some((18, 36))));
    if let Some(view) = state.place_mut().device_view.as_mut() {
        view.face_style.on = true;
        if let Some(agent) = view.inbox.agents.iter_mut().find(|a| !a.chief) {
            agent.face = Some(AgentFace {
                pack: "buddies".to_owned(),
                shape: "mochi".to_owned(),
                color: 0,
                view_box: "2 2 20 20".to_owned(),
            });
        }
    }

    let sink = Arc::new(Mutex::new(Vec::new()));
    state.graphics.attach_sink(sink.clone());

    let backend = TestBackend::new(160, 48);
    let mut terminal = match Terminal::new(backend) {
        Ok(t) => t,
        Err(err) => {
            assert!(err.to_string().is_empty(), "terminal init failed: {err}");
            return;
        }
    };
    let frame1 = terminal.draw(|f| crate::ui::draw(f, &mut state));
    assert!(frame1.is_ok());
    let first_bytes = sink
        .lock()
        .ok()
        .map(|mut g| std::mem::take(&mut *g))
        .unwrap_or_default();
    let first_text = String::from_utf8_lossy(&first_bytes);
    assert!(first_text.contains("\x1b_Ga=t,f=100,i=1,q=2;"));
    assert!(first_text.contains("\x1b_Ga=p,U=1,i=1,c=3,r=1,q=2;\x1b\\"));

    let has_placeholder = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .any(|c| c.symbol().starts_with(PLACEHOLDER));
    assert!(
        has_placeholder,
        "expected U+10EEEE placeholder cells in frame"
    );

    // Second frame with identical state must emit strictly 0 upload bytes.
    let frame2 = terminal.draw(|f| crate::ui::draw(f, &mut state));
    assert!(frame2.is_ok());
    let second_bytes = sink
        .lock()
        .ok()
        .map(|mut g| std::mem::take(&mut *g))
        .unwrap_or_default();
    assert!(
        second_bytes.is_empty(),
        "expected 0 B/frame steady state, got {} bytes",
        second_bytes.len()
    );
}
