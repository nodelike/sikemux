//! The Library's card pictures: each artifact as it opens, taken sharp in the theme worn and
//! kept beside its page. Only the cards on screen are taken, one at a time.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::Context;
use sikemux_calls::call;
use sikemux_calls::harness::{ListedPage, PageParams};

use crate::core::Target;
use crate::desk::PageFiles;
use crate::hosts::Place;
use crate::theme::Tokens;
use crate::workbench::Workbench;

/// A card picture's size in pixels, twice the widest card in a gallery of two columns or more.
const KEPT: (u32, u32) = (960, 600);

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    id: String,
    shown_at: u64,
    dark: bool,
}

#[derive(Clone)]
enum Card {
    Ready(PathBuf),
    /// Not taken yet, and where it goes.
    Wanted(PathBuf),
    Missing,
}

#[derive(Default)]
pub(super) struct Cards {
    known: HashMap<Key, Card>,
    /// The cards on screen without a picture, from the top.
    waiting: VecDeque<(Key, PathBuf)>,
    taking: bool,
}

impl Cards {
    pub(super) fn clear(&mut self) {
        self.known.clear();
        self.waiting.clear();
    }

    /// Starts over on which cards are on screen, as they are about to be drawn.
    pub(super) fn drawing(&mut self) {
        self.waiting.clear();
    }

    /// The picture on `page`'s card, which is asked for when there is none yet.
    pub(super) fn picture(
        &mut self,
        page: &ListedPage,
        place: &Place,
        dark: bool,
    ) -> Option<PathBuf> {
        if *place != Place::This {
            return None;
        }
        let key = Key {
            id: page.id.clone(),
            shown_at: page.shown_at,
            dark,
        };
        let card = self.known.entry(key.clone()).or_insert_with(|| {
            let file = pages_folder()
                .and_then(|dir| sikemux_pages::card_picture_file(&dir, &key.id, dark));
            match file {
                Some(file) if file.is_file() => Card::Ready(file),
                Some(file) => Card::Wanted(file),
                None => Card::Missing,
            }
        });
        match card {
            Card::Ready(file) => Some(file.clone()),
            Card::Wanted(file) => {
                self.waiting.push_back((key, file.clone()));
                None
            }
            Card::Missing => None,
        }
    }

    /// The next card to take, passing over those taken since they were asked for.
    fn next(&mut self) -> Option<(Key, PathBuf)> {
        loop {
            let (key, file) = self.waiting.pop_front()?;
            if matches!(self.known.get(&key), Some(Card::Wanted(_))) {
                return Some((key, file));
            }
        }
    }
}

fn pages_folder() -> Option<PathBuf> {
    Some(sikemux_process::paths::data_dir()?.join(sikemux_pages::FOLDER))
}

impl Workbench {
    /// Takes the pictures the cards on screen wait for, until none do.
    pub(super) fn take_card_pictures(&self, cx: &mut Context<Self>) {
        {
            let mut cards = self.library.cards.borrow_mut();
            if cards.taking || cards.waiting.is_empty() {
                return;
            }
            cards.taking = true;
        }
        cx.spawn(async move |bench, cx| loop {
            let next = bench.update(cx, |bench, cx| {
                let mut cards = bench.library.cards.borrow_mut();
                let next = cards.next();
                cards.taking = next.is_some();
                let (key, file) = next?;
                let files = bench.desks.read(cx).page_files.clone();
                Some((key, file, files, Target::here(&bench.asks)))
            });
            let Ok(Some((key, file, files, target))) = next else {
                return;
            };
            let taken = crate::desk::run(take(key.id.clone(), files, target)).await;
            let taken = taken.and_then(Result::ok);
            let worn = cx.update(|cx| Tokens::get(cx).dark);
            // A theme changed meanwhile may be in the picture, so it is left for another go.
            let card = match taken {
                Some(_) if worn != key.dark => None,
                Some(picture) => {
                    let (id, dark, at) = (key.id.clone(), key.dark, file.clone());
                    let kept = crate::desk::run(async move {
                        let keep = move || keep(&id, dark, &at, &picture);
                        tokio::task::spawn_blocking(keep).await.ok().flatten()
                    });
                    match kept.await.flatten() {
                        Some(true) => Some(Card::Ready(file)),
                        Some(false) => None,
                        None => Some(Card::Missing),
                    }
                }
                None => Some(Card::Missing),
            };
            let told = bench.update(cx, |bench, cx| {
                {
                    let mut cards = bench.library.cards.borrow_mut();
                    match card {
                        Some(card) => cards.known.insert(key, card),
                        None => cards.known.remove(&key),
                    };
                }
                bench.parts.redraw_stage(cx);
            });
            if told.is_err() {
                return;
            }
        })
        .detach();
    }
}

/// `id`'s page laid out off screen, as a lossless picture.
async fn take(id: String, files: Arc<PageFiles>, target: Target) -> Result<Vec<u8>, String> {
    let params = PageParams::new(&id).without_html().without_picture();
    let page = target
        .request_typed::<call::ReadPage>(params)
        .await
        .map_err(|error| error.to_string())?;
    let url = files.kept_url(&id, &page, true)?;
    files.engine()?.artifact_picture_png("", &url).await
}

/// Keeps the card of the PNG `picture` at `file`; none when it could not, and false when the
/// page was written again since.
fn keep(id: &str, dark: bool, file: &Path, picture: &[u8]) -> Option<bool> {
    let decoded = image::load_from_memory_with_format(picture, image::ImageFormat::Png).ok()?;
    let (width, height) = (decoded.width(), decoded.height());
    let top = decoded.crop_imm(0, 0, width, height.min(width * KEPT.1 / KEPT.0));
    let small = top
        .resize_exact(KEPT.0, KEPT.1, image::imageops::FilterType::CatmullRom)
        .into_rgb8();
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 88)
        .encode_image(&small)
        .ok()?;
    sikemux_pages::keep_card_picture(&pages_folder()?, id, dark, file, &bytes).ok()
}
