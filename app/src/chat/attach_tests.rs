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

#[cfg(unix)]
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

    // APFS case-insensitivity across /Volumes, home, privacy folders, and workspace roots.
    assert!(is_macos_privacy_path(
        Path::new("/volumes/Drive/shot.png"),
        Some(home),
        &workspace,
    ));
    assert!(is_macos_privacy_path(
        Path::new("/users/ALEX/desktop/shot.png"),
        Some(home),
        &workspace,
    ));
    let desktop_workspace = [Path::new("/Users/alex/Desktop/MyRepo")];
    assert!(!is_macos_privacy_path(
        Path::new("/Users/alex/Desktop/myrepo/src/main.rs"),
        Some(home),
        &desktop_workspace,
    ));
    assert!(is_macos_privacy_path(
        Path::new("/Users/alex/Desktop/MyRepoExtra/shot.png"),
        Some(home),
        &desktop_workspace,
    ));

    // Lexical `..` traversal must be normalized before matching workspaces or privacy folders.
    assert!(is_macos_privacy_path(
        Path::new("/Users/alex/Desktop/MyRepo/../../Documents/x.pdf"),
        Some(home),
        &desktop_workspace,
    ));
    assert!(is_macos_privacy_path(
        Path::new("/Users/alex/proj/app/../../Desktop/shot.png"),
        Some(home),
        &workspace,
    ));
    assert!(!is_macos_privacy_path(
        Path::new("/Users/alex/Desktop/../proj/a.rs"),
        Some(home),
        &workspace,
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

#[cfg(unix)]
#[test]
fn macos_privacy_scope_resolves_symlinks() {
    use std::os::unix::fs::symlink;

    let home = tempfile::tempdir().unwrap();
    let desktop = home.path().join("Desktop");
    let desktop_repo = desktop.join("real-repo");
    let proj_app = home.path().join("proj/app");
    std::fs::create_dir_all(desktop_repo.join("src")).unwrap();
    std::fs::create_dir_all(&proj_app).unwrap();

    let shot = desktop.join("shot.png");
    let repo_file = desktop_repo.join("src/main.rs");
    let app_file = proj_app.join("file.rs");
    let outside = home.path().join("proj/outside.png");
    std::fs::write(&shot, b"png").unwrap();
    std::fs::write(&repo_file, b"fn main() {}").unwrap();
    std::fs::write(&app_file, b"fn app() {}").unwrap();
    std::fs::write(&outside, b"png").unwrap();

    let link_to_desktop = proj_app.join("link-to-desktop.png");
    symlink(&shot, &link_to_desktop).unwrap();
    let link_to_desktop_repo = home.path().join("proj/link-to-desktop-repo");
    symlink(&desktop_repo, &link_to_desktop_repo).unwrap();
    let link_from_desktop_to_outside = desktop.join("link-to-outside.png");
    symlink(&outside, &link_from_desktop_to_outside).unwrap();
    let desktop_link_to_app = desktop.join("repo-link");
    symlink(&proj_app, &desktop_link_to_app).unwrap();

    let app_scope = MacosPrivacyScope::resolve(Some(home.path().to_path_buf()), vec![proj_app]);
    assert!(app_scope.should_stage(&link_to_desktop));
    assert!(!app_scope.should_stage(&app_file));
    assert!(app_scope.should_stage(&link_from_desktop_to_outside));

    let linked_ws_scope = MacosPrivacyScope::resolve(
        Some(home.path().to_path_buf()),
        vec![link_to_desktop_repo.clone()],
    );
    assert!(!linked_ws_scope.should_stage(&repo_file));
    assert!(!linked_ws_scope.should_stage(&link_to_desktop_repo.join("src/main.rs")));
    assert!(linked_ws_scope.should_stage(&shot));

    let desktop_link_ws_scope = MacosPrivacyScope::resolve(
        Some(home.path().to_path_buf()),
        vec![desktop_link_to_app.clone()],
    );
    assert!(!desktop_link_ws_scope.should_stage(&desktop_link_to_app.join("file.rs")));
}

#[cfg(target_os = "macos")]
#[gpui::test]
fn agent_workspaces_unwraps_reply_composer_owners(cx: &mut TestAppContext) {
    use crate::chat::sync::tests::{chatting, settle};
    use crate::core::Update;
    use serde_json::json;

    let (bench, updates, _asked, window) = chatting(cx);
    let call: sikemux_view::calls::PersonCall = serde_json::from_value(json!({
        "id": "c1",
        "project": "/tmp/sikemux",
        "kind": "taste",
        "asker": { "agentId": "worker-1", "name": "Worker", "cli": "claude" },
        "about": { "agentId": "worker-1", "name": "Worker", "cli": "claude" },
        "question": "Check?",
        "canHandBack": false,
        "state": "open",
        "options": [],
        "raisedAt": 1,
        "shownIn": [],
    }))
    .expect("call");

    let mut view = window.update(|_, cx| bench.read(cx).this_view().expect("view").clone());
    view.calls.push(call);
    updates
        .send(Update::View(Place::This, Box::new(view)))
        .expect("window listens");
    settle(window);

    let expected = vec![PathBuf::from("/tmp/sikemux")];
    window.update(|_, cx| {
        let bench = bench.read(cx);
        assert_eq!(bench.agent_workspaces("worker-1"), expected);
        assert_eq!(
            bench.agent_workspaces(&crate::calls::reply::owner("c1")),
            expected
        );
        assert_eq!(
            bench.agent_workspaces(&crate::calls::reply::page_owner("art-1", "worker-1")),
            expected
        );
        assert_eq!(
            bench.agent_workspaces(&crate::calls::reply::work_owner(42, "worker-1")),
            expected
        );
    });
}

#[cfg(target_os = "macos")]
#[gpui::test]
fn attach_local_macos_falls_back_to_original_path_on_keep_rpc_error(cx: &mut TestAppContext) {
    use crate::chat::sync::tests::{chatting, settle};
    use crate::core::{Ask, ChatAsk};

    let (bench, _updates, mut asked, window) = chatting(cx);
    while asked.try_recv().is_ok() {}

    let home = tempfile::tempdir().unwrap();
    let desktop = home.path().join("Desktop");
    std::fs::create_dir_all(&desktop).unwrap();
    let shot = desktop.join("Screenshot 2026-12-28 at 23.11.56.png");
    std::fs::write(&shot, b"png").unwrap();

    window.update(|window, cx| {
        bench.update(cx, |bench, cx| {
            bench.attach_local_macos(
                "worker-1",
                vec![shot.clone()],
                Some(home.path().to_path_buf()),
                Vec::new(),
                window,
                cx,
            );
        });
    });
    settle(window);

    let mut refused = false;
    while let Ok(ask) = asked.try_recv() {
        if let Ask::Chat(ChatAsk::Keep { kept, .. }) = ask {
            let _ = kept.send(Err("AttachFile RPC failed".to_owned()));
            refused = true;
        }
    }
    assert!(refused, "expected AttachFile staging request");
    settle(window);

    let attached = window.update(|_, cx| {
        bench
            .read(cx)
            .composing("worker-1")
            .expect("composer")
            .attachments
            .contains(&shot)
    });
    assert!(
        attached,
        "expected fallback to original path {} when AttachFile fails",
        shot.display()
    );
}

#[gpui::test]
fn local_clipboard_image_paste_writes_directly_without_keep_rpc(cx: &mut TestAppContext) {
    use crate::chat::sync::tests::{chatting, settle};
    use crate::core::{Ask, ChatAsk};

    let (bench, _updates, mut asked, window) = chatting(cx);
    while asked.try_recv().is_ok() {}

    let pasted_dir = tempfile::tempdir().expect("tempdir");
    let png_bytes = crate::picture::encode_png(&image::DynamicImage::ImageRgba8(
        image::RgbaImage::from_pixel(2, 2, image::Rgba([10, 20, 30, 255])),
    ))
    .expect("encode png");
    let item = ClipboardItem::new_image(&gpui_kit::Image::from_bytes(
        gpui_kit::ImageFormat::Png,
        png_bytes.clone(),
    ));

    let took = window.update(|window, cx| {
        bench.update(cx, |bench, cx| {
            bench.pasted_with_dir(
                "worker-1",
                &item,
                Some(pasted_dir.path().to_path_buf()),
                window,
                cx,
            )
        })
    });
    assert!(took, "clipboard image entry must be consumed");
    settle(window);

    let mut saw_keep = false;
    while let Ok(ask) = asked.try_recv() {
        match ask {
            Ask::Chat(ChatAsk::Keep { .. }) => saw_keep = true,
            Ask::On(_, inner) if matches!(*inner, Ask::Chat(ChatAsk::Keep { .. })) => {
                saw_keep = true;
            }
            _ => {}
        }
    }
    assert!(
        !saw_keep,
        "Place::This clipboard image paste must not send ChatAsk::Keep / Request::AttachFile"
    );

    let attached: Vec<PathBuf> = window.update(|_, cx| {
        bench
            .read(cx)
            .composing("worker-1")
            .expect("composer")
            .attachments
            .iter()
            .cloned()
            .collect()
    });
    assert_eq!(attached.len(), 1, "expected 1 local attachment");
    let path = &attached[0];
    assert!(
        path.starts_with(pasted_dir.path()),
        "attachment {} should be in {}",
        path.display(),
        pasted_dir.path().display()
    );
    assert_eq!(
        std::fs::read(path).expect("saved image readable"),
        png_bytes
    );
}

#[gpui::test]
fn remote_clipboard_image_paste_still_uses_keep_rpc(cx: &mut TestAppContext) {
    use crate::chat::sync::tests::{chatting, settle};
    use crate::core::{Ask, ChatAsk, Update};

    let (bench, updates, mut asked, window) = chatting(cx);
    let remote = Place::Account("remote-host".into());
    let mut remote_view = window.update(|_, cx| bench.read(cx).this_view().expect("view").clone());
    remote_view.workspace.agents[0].id = "remote-worker".into();
    remote_view.inbox.agents[0].agent_id = "remote-worker".into();
    updates
        .send(Update::View(remote, Box::new(remote_view)))
        .expect("send remote view");
    settle(window);
    while asked.try_recv().is_ok() {}

    let pasted_dir = tempfile::tempdir().expect("tempdir");
    let png_bytes = crate::picture::encode_png(&image::DynamicImage::ImageRgba8(
        image::RgbaImage::from_pixel(2, 2, image::Rgba([40, 50, 60, 255])),
    ))
    .expect("encode png");
    let item = ClipboardItem::new_image(&gpui_kit::Image::from_bytes(
        gpui_kit::ImageFormat::Png,
        png_bytes,
    ));

    let took = window.update(|window, cx| {
        bench.update(cx, |bench, cx| {
            bench.pasted_with_dir(
                "remote-worker",
                &item,
                Some(pasted_dir.path().to_path_buf()),
                window,
                cx,
            )
        })
    });
    assert!(took);
    settle(window);

    let mut saw_keep = false;
    while let Ok(ask) = asked.try_recv() {
        if let Ask::On(host, inner) = ask {
            if let Ask::Chat(ChatAsk::Keep { agent, kept, .. }) = *inner {
                assert_eq!(host, "remote-host");
                assert_eq!(agent, "remote-worker");
                let _ = kept.send(Ok(PathBuf::from("/remote/pasted/shot.png")));
                saw_keep = true;
            }
        }
    }
    assert!(
        saw_keep,
        "Place::Account clipboard image paste must send ChatAsk::Keep"
    );
    assert!(
        std::fs::read_dir(pasted_dir.path())
            .expect("read_dir")
            .next()
            .is_none(),
        "remote paste must not write into local pasted dir"
    );
}
