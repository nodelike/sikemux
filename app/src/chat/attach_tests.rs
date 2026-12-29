use super::*;
use gpui::{Bounds, Pixels, Render, TestAppContext};
use std::cell::RefCell;

const LONG_FILE: &str = "Kishore Gunalan - Yenvee Residency Rental Agreement.pdf";

struct ChipProbe {
    width: Option<Pixels>,
    label: SharedString,
    pill: Rc<RefCell<Option<Bounds<Pixels>>>>,
    children: Rc<RefCell<Vec<Bounds<Pixels>>>>,
}

impl Render for ChipProbe {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pill_slot = self.pill.clone();
        let children_slot = self.children.clone();
        let face = chip_face(
            self.label.clone(),
            None,
            false,
            div().size(px(13.)).into_any_element(),
            cx,
        )
        .when_some(self.width, |face, _| face.w_full())
        .h(px(20.))
        .on_children_prepainted(move |bounds, _, _| {
            *children_slot.borrow_mut() = bounds;
        });
        div()
            .when_some(self.width, |wrap, width| wrap.w(width))
            .flex()
            .items_center()
            .on_children_prepainted(move |bounds, _, _| {
                *pill_slot.borrow_mut() = bounds.first().copied();
            })
            .child(face)
    }
}

#[gpui::test]
fn long_filename_chip_stays_inside_its_pill(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::theme::install(cx);
    });
    for limit in [px(CHIP_WIDEST), px(160.)] {
        let pill = Rc::new(RefCell::new(None));
        let children = Rc::new(RefCell::new(Vec::new()));
        let probe = ChipProbe {
            width: Some(limit),
            label: LONG_FILE.into(),
            pill: pill.clone(),
            children: children.clone(),
        };
        let (_, cx) = cx.add_window_view(|_, _| probe);
        cx.refresh().ok();
        let pill = pill.borrow().expect("pill bounds");
        let children = children.borrow();
        assert_eq!(children.len(), 2, "mark and filename cell");
        assert!(
            pill.size.width <= limit,
            "pill width {:?} exceeded limit {limit:?}",
            pill.size.width
        );
        assert!(
            children[1].right() <= pill.right(),
            "filename cell right {:?} spilled past pill right {:?}",
            children[1].right(),
            pill.right()
        );
        assert!(
            children[1].size.width > px(0.),
            "filename cell should keep visible width"
        );
    }
}

#[gpui::test]
fn short_chip_keeps_its_natural_width_without_collapsing(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::theme::install(cx);
    });
    let pill = Rc::new(RefCell::new(None));
    let children = Rc::new(RefCell::new(Vec::new()));
    let probe = ChipProbe {
        width: None,
        label: "main.rs".into(),
        pill: pill.clone(),
        children: children.clone(),
    };
    let (_, cx) = cx.add_window_view(|_, _| probe);
    cx.refresh().ok();
    let pill = pill.borrow().expect("pill bounds");
    let children = children.borrow();
    assert_eq!(children.len(), 2);
    assert!(
        children[1].size.width > px(20.),
        "short label should keep its natural width, got {:?}",
        children[1].size.width
    );
    assert!(pill.size.width > children[1].size.width);
}

#[gpui::test]
fn chip_inside_tracked_heading_matches_measured_width_without_clipping(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::theme::install(cx);
    });

    struct HeadingChipProbe {
        tracked: bool,
        pill: Rc<RefCell<Option<Bounds<Pixels>>>>,
        measured: Rc<RefCell<Option<Pixels>>>,
    }

    impl Render for HeadingChipProbe {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let font = SharedString::from(".SystemUIFont");
            let size = px(14.5);
            let words = measure_chip_text("@Chiaotzu", size, &font, window);
            *self.measured.borrow_mut() = Some((words + px(CHIP_FRAME + 1.)).ceil());
            let pill_slot = self.pill.clone();
            let face = chip_face(
                "@Chiaotzu".into(),
                None,
                false,
                div().size(px(14.)).into_any_element(),
                cx,
            )
            .h(px(20.));
            div()
                .when(self.tracked, |heading| {
                    heading
                        .font_weight(FontWeight::SEMIBOLD)
                        .letter_spacing(0.16)
                        .italic()
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .text_size(size)
                        .font_family(font)
                        .on_children_prepainted(move |bounds, _, _| {
                            *pill_slot.borrow_mut() = bounds.first().copied();
                        })
                        .child(face),
                )
        }
    }

    let plain_pill = Rc::new(RefCell::new(None));
    let plain_measured = Rc::new(RefCell::new(None));
    let (_, plain_cx) = cx.add_window_view({
        let (pill, measured) = (plain_pill.clone(), plain_measured.clone());
        move |_, _| HeadingChipProbe {
            tracked: false,
            pill,
            measured,
        }
    });
    plain_cx.refresh().ok();

    let heading_pill = Rc::new(RefCell::new(None));
    let heading_measured = Rc::new(RefCell::new(None));
    let (_, heading_cx) = cx.add_window_view({
        let (pill, measured) = (heading_pill.clone(), heading_measured.clone());
        move |_, _| HeadingChipProbe {
            tracked: true,
            pill,
            measured,
        }
    });
    heading_cx.refresh().ok();

    let plain_w = plain_pill.borrow().expect("plain pill").size.width;
    let heading_w = heading_pill.borrow().expect("heading pill").size.width;
    let measured_w = heading_measured.borrow().expect("measured width");
    assert!(
        (heading_w - plain_w).abs() < px(0.5),
        "chip width inside tracked heading ({heading_w:?}) should match plain chip ({plain_w:?})"
    );
    assert!(
        heading_w <= measured_w,
        "chip width ({heading_w:?}) should fit measured box ({measured_w:?}) without clipping"
    );
}

#[test]
fn macos_privacy_paths_outside_workspace_are_staged_for_core() {
    let home = Path::new("/Users/alex");
    let workspace = [Path::new("/Users/alex/proj/app")];
    assert!(is_macos_privacy_path(
        Path::new("/Users/alex/Desktop/Screenshot 2026-12-28 at 23.11.56.png"),
        Some(home),
        &workspace,
    ));
    assert!(is_macos_privacy_path(
        Path::new("/Users/alex/Desktop/Screenshot 2026-12-28 at 11.11.56\u{202f}PM.png"),
        Some(home),
        &workspace,
    ));
    assert!(is_macos_privacy_path(
        Path::new("/Users/alex/Downloads/mockup.png"),
        Some(home),
        &workspace,
    ));
    assert!(is_macos_privacy_path(
        Path::new("/Users/alex/Documents/notes.pdf"),
        Some(home),
        &workspace,
    ));
    assert!(is_macos_privacy_path(
        Path::new("/Users/alex/Library/Mobile Documents/com~apple~CloudDocs/shot.png"),
        Some(home),
        &workspace,
    ));
    assert!(is_macos_privacy_path(
        Path::new("/Volumes/Drive/shot.png"),
        Some(home),
        &workspace,
    ));

    // Files inside the workspace itself stay on their real path so the agent can edit them.
    let desktop_workspace = [Path::new("/Users/alex/Desktop/my-repo")];
    assert!(!is_macos_privacy_path(
        Path::new("/Users/alex/Desktop/my-repo/src/main.rs"),
        Some(home),
        &desktop_workspace,
    ));
    // Non-TCC project/temp paths are not copied unnecessarily.
    assert!(!is_macos_privacy_path(
        Path::new("/Users/alex/proj/app/src/main.rs"),
        Some(home),
        &workspace,
    ));
    assert!(!is_macos_privacy_path(
        Path::new("/tmp/scratch.png"),
        Some(home),
        &workspace,
    ));
}
