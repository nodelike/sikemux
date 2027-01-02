//! Public links of artifacts and decks: made and copied in one step, and stopped again.

use gpui_kit::component::menu::PopupMenu;
use gpui_kit::{px, App, ClipboardItem, Context, WeakEntity};
use sikemux_calls::call;
use sikemux_calls::harness::{
    PageParams, ShareDeliverableParams, SharePageParams, ShareSource, StopDeliverableShareParams,
};

use crate::core::Target;
use crate::editor::FileKey;
use crate::icons::Icon;
use crate::toast;
use crate::ui::MenuRow;
use crate::workbench::Workbench;

/// What making a public link means, said before one is made. Such links do not expire.
pub(crate) const PUBLIC_LINK_BODY: &str =
    n!("Anyone with the link can open it, without signing in, until you stop sharing.");

/// The Share menu of artifact `id`: its public link copied, and stopped once there is one.
pub(crate) fn artifact_rows(
    popup: PopupMenu,
    bench: &WeakEntity<Workbench>,
    id: &str,
    title: &str,
    cx: &App,
) -> PopupMenu {
    let (shared, busy) = bench.upgrade().map_or((false, true), |bench| {
        let pages = &bench.read(cx).pages;
        (pages.share_of(id).is_some(), pages.link_busy(id))
    });
    let label = match busy && !shared {
        true => t!("Making link…"),
        false => t!("Copy public link"),
    };
    let (copying, copied, title) = (bench.clone(), id.to_owned(), title.to_owned());
    let popup = popup.min_w(px(210.)).item(
        MenuRow::new(label)
            .icon(Icon::Link)
            .item(cx)
            .disabled(busy)
            .on_click(move |_, _, cx| {
                let _ = copying.update(cx, |bench, cx| bench.copy_public_link(&copied, &title, cx));
            }),
    );
    if !shared {
        return popup;
    }
    let label = match busy {
        true => t!("Stopping…"),
        false => t!("Stop sharing"),
    };
    let (stopping, stopped) = (bench.clone(), id.to_owned());
    popup.item(
        MenuRow::new(label)
            .icon(Icon::Unlink)
            .item(cx)
            .disabled(busy)
            .on_click(move |_, _, cx| {
                let _ = stopping.update(cx, |bench, cx| bench.stop_public_link(&stopped, cx));
            }),
    )
}

impl Workbench {
    /// Copies page `id`'s public link; when it has none, makes it once the person agrees.
    fn copy_public_link(&mut self, id: &str, title: &str, cx: &mut Context<Self>) {
        if self.pages.link_busy(id) {
            return;
        }
        if let Some(url) = self.pages.share_of(id).map(|share| share.url.clone()) {
            self.public_link_copied(url, cx);
            return;
        }
        let id = id.to_owned();
        self.confirm_public_link(title, move |bench, cx| bench.make_public_link(&id, cx), cx);
    }

    fn make_public_link(&mut self, id: &str, cx: &mut Context<Self>) {
        let target = self
            .pages
            .place_of(id)
            .map(|place| Target::new(&self.asks, place))
            .unwrap_or_else(|| self.target());
        let asked = target.request_typed::<call::SharePage>(SharePageParams {
            id: id.to_owned(),
            lifetime_ms: 0,
            anyone: true,
            told: true,
            theme: String::new(),
            share_id: None,
            access_level: None,
            org_id: None,
            project_id: None,
        });
        self.pages.set_link_busy(id, true);
        let id = id.to_owned();
        cx.spawn(async move |bench, cx| {
            let answer = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                bench.pages.set_link_busy(&id, false);
                match answer {
                    Ok(share) => {
                        let url = share.url.clone();
                        bench.pages.shared_now(&id, Some(share));
                        bench.public_link_copied(url, cx);
                    }
                    Err(error) => bench.notify(toast::error(error), cx),
                }
            });
        })
        .detach();
    }

    fn stop_public_link(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.pages.link_busy(id) {
            return;
        }
        let target = self
            .pages
            .place_of(id)
            .map(|place| Target::new(&self.asks, place))
            .unwrap_or_else(|| self.target());
        let stopped = target.request_typed::<call::StopPageShare>(PageParams::new(id));
        self.pages.set_link_busy(id, true);
        let id = id.to_owned();
        cx.spawn(async move |bench, cx| {
            let answer = stopped.await;
            let _ = bench.update(cx, |bench, cx| {
                bench.pages.set_link_busy(&id, false);
                match answer {
                    Ok(()) => {
                        bench.pages.shared_now(&id, None);
                        bench.notify(toast::success(t!("Stopped sharing")), cx);
                    }
                    Err(error) => bench.notify(toast::error(error), cx),
                }
            });
        })
        .detach();
    }

    /// Puts `url` on the clipboard and says so.
    fn public_link_copied(&mut self, url: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(url));
        self.notify(toast::success(t!("Public link copied")), cx);
    }

    /// Asks before `title` goes on a public link, and does `make` on a yes.
    fn confirm_public_link(
        &mut self,
        title: &str,
        make: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.confirm(
            t!("Create a public link to {title}?", title = title),
            crate::i18n::tr(PUBLIC_LINK_BODY),
            t!("Create public link"),
            false,
            move |bench, yes, _, cx| {
                if yes {
                    make(bench, cx);
                }
            },
            cx,
        );
    }

    /// Copies a deck's public link; when it has none, makes it once the person agrees.
    pub(crate) fn copy_deck_public_link(
        &mut self,
        key: &FileKey,
        title: &str,
        cx: &mut Context<Self>,
    ) {
        if self.editors.read(cx).deck_share_busy(key) {
            return;
        }
        if let Some(url) = self
            .editors
            .read(cx)
            .deck_share_of(key)
            .map(|share| share.url.clone())
        {
            self.public_link_copied(url, cx);
            return;
        }
        let (key, named) = (key.clone(), title.to_owned());
        self.confirm_public_link(
            title,
            move |bench, cx| bench.make_deck_public_link(&key, &named, cx),
            cx,
        );
    }

    fn make_deck_public_link(&mut self, key: &FileKey, title: &str, cx: &mut Context<Self>) {
        let target = Target::new(&self.asks, key.place.clone());
        let path = key.path.to_string_lossy().into_owned();
        let asked = target.share_deliverable(ShareDeliverableParams {
            items: vec![ShareSource::File { path, title: None }],
            title: Some(title.to_owned()),
            share_id: None,
            told: true,
            strip_speaker_notes: true,
            access_level: None,
            org_id: None,
            project_id: None,
        });
        let key = key.clone();
        self.editors.update(cx, |editors, cx| {
            editors.set_deck_share_busy(&key, true, cx)
        });
        cx.spawn(async move |bench, cx| {
            let answer = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                bench.editors.update(cx, |editors, cx| {
                    editors.set_deck_share_busy(&key, false, cx);
                });
                match answer {
                    Ok(made) => {
                        let url = made.share.url.clone();
                        bench.editors.update(cx, |editors, cx| {
                            editors.set_deck_share(&key, Some(made.share), cx);
                        });
                        bench.public_link_copied(url, cx);
                    }
                    Err(error) => bench.notify(toast::error(error), cx),
                }
            });
        })
        .detach();
    }

    /// Stops a deck's public deliverable link immediately.
    pub(crate) fn stop_deck_public_link(&mut self, key: &FileKey, cx: &mut Context<Self>) {
        if self.editors.read(cx).deck_share_busy(key) {
            return;
        }
        let Some(share_id) = self
            .editors
            .read(cx)
            .deck_share_of(key)
            .map(|share| share.share_id.clone())
        else {
            return;
        };
        let target = Target::new(&self.asks, key.place.clone());
        let path = key.path.to_string_lossy().into_owned();
        let stopped = target.stop_deliverable_share(StopDeliverableShareParams {
            share_id: Some(share_id),
            path: None,
            items: vec![ShareSource::File { path, title: None }],
        });
        let key = key.clone();
        self.editors.update(cx, |editors, cx| {
            editors.set_deck_share_busy(&key, true, cx)
        });
        cx.spawn(async move |bench, cx| {
            let answer = stopped.await;
            let _ = bench.update(cx, |bench, cx| {
                bench.editors.update(cx, |editors, cx| {
                    editors.set_deck_share_busy(&key, false, cx);
                });
                match answer {
                    Ok(()) => {
                        bench.editors.update(cx, |editors, cx| {
                            editors.set_deck_share(&key, None, cx);
                        });
                        bench.notify(toast::success(t!("Stopped sharing")), cx);
                    }
                    Err(error) => bench.notify(toast::error(error), cx),
                }
            });
        })
        .detach();
    }
}
