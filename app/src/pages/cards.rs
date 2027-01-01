//! The Library's card pictures: each artifact as it opens, taken sharp in the theme worn and
//! kept beside its page. Visible cards render first with bounded concurrency, followed by a
//! short lookahead below the fold.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use gpui_kit::Context;
use sikemux_calls::harness::ListedPage;

use crate::desk::PageFiles;
use crate::hosts::Place;
use crate::stage_screen::Screen;
use crate::theme::Tokens;
use crate::workbench::Workbench;

/// Maximum concurrent off-screen WebKit captures for Library cards.
const CARD_WORKERS: usize = 4;
const MAX_KNOWN: usize = 2048;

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
    /// Currently being rendered by a worker.
    Taking,
    Missing,
}

#[derive(Default)]
pub(super) struct Cards {
    known: HashMap<Key, Card>,
    /// Cards without a picture yet: visible ones first, then a short lookahead below the fold.
    waiting: VecDeque<(Key, PathBuf)>,
    in_flight: usize,
}

impl Cards {
    /// Drops only failed/missing entries when reopening Library so already-ready cards render
    /// immediately without redundant filesystem checks.
    pub(super) fn retry_missing(&mut self) {
        self.known.retain(|_, card| !matches!(card, Card::Missing));
        if self.known.len() > MAX_KNOWN {
            self.known.retain(|_, card| matches!(card, Card::Taking));
        }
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
        self.resolve(page, place, dark)
    }

    /// Queues a card just below the visible viewport behind all visible cards.
    pub(super) fn prefetch(&mut self, page: &ListedPage, place: &Place, dark: bool) {
        let _ = self.resolve(page, place, dark);
    }

    fn resolve(&mut self, page: &ListedPage, place: &Place, dark: bool) -> Option<PathBuf> {
        if *place != Place::This {
            return None;
        }
        let key = Key {
            id: page.id.clone(),
            shown_at: page.shown_at,
            dark,
        };
        let card = self.known.entry(key.clone()).or_insert_with(|| {
            let file =
                pages_folder().and_then(|dir| sikemux_pages::card_picture_file(dir, &key.id, dark));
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
            Card::Taking | Card::Missing => None,
        }
    }

    /// Claims the next queued card to capture, skipping any already ready, in flight, or missing.
    fn next(&mut self) -> Option<(Key, PathBuf)> {
        loop {
            let (key, file) = self.waiting.pop_front()?;
            if matches!(self.known.get(&key), Some(Card::Wanted(_))) {
                self.known.insert(key.clone(), Card::Taking);
                return Some((key, file));
            }
        }
    }
}

fn pages_folder() -> Option<&'static Path> {
    static FOLDER: OnceLock<Option<PathBuf>> = OnceLock::new();
    FOLDER
        .get_or_init(|| Some(sikemux_process::paths::data_dir()?.join(sikemux_pages::FOLDER)))
        .as_deref()
}

/// Saves an already-captured 960x600 JPEG card picture beside `id`'s kept page.
pub(crate) fn save_card_picture(id: &str, dark: bool, jpeg: &[u8]) -> Option<PathBuf> {
    let dir = pages_folder()?;
    let file = sikemux_pages::card_picture_file(dir, id, dark)?;
    match sikemux_pages::keep_card_picture(dir, id, dark, &file, jpeg) {
        Ok(true) => Some(file),
        _ => None,
    }
}

impl Workbench {
    /// Takes the pictures the cards on screen wait for, up to `CARD_WORKERS` concurrently.
    pub(super) fn take_card_pictures(&self, cx: &mut Context<Self>) {
        if self.screen() != Some(Screen::Library) || self.library.is_reading() {
            return;
        }
        let mut launch = Vec::new();
        {
            let mut cards = self.library.cards.borrow_mut();
            while cards.in_flight < CARD_WORKERS {
                let Some((key, file)) = cards.next() else {
                    break;
                };
                cards.in_flight += 1;
                launch.push((key, file));
            }
        }
        if launch.is_empty() {
            return;
        }
        let files = self.desks.read(cx).page_files.clone();
        for (first_key, first_file) in launch {
            let files = files.clone();
            cx.spawn(async move |bench, cx| {
                let mut current = (first_key, first_file);
                loop {
                    let (key, file) = current;
                    let taken = crate::desk::run(take(key.id.clone(), files.clone())).await;
                    let taken = taken.and_then(Result::ok);
                    let worn = cx.update(|cx| Tokens::get(cx).dark);
                    // A theme changed meanwhile may be in the picture, so it is left for another go.
                    let card = match taken {
                        Some(_) if worn != key.dark => None,
                        Some(jpeg) => {
                            let (id, dark, at) = (key.id.clone(), key.dark, file.clone());
                            let kept = crate::desk::run(async move {
                                let save = move || save_at(&id, dark, &at, &jpeg);
                                sikemux_base::runtime::spawn_blocking(save)
                                    .await
                                    .ok()
                                    .flatten()
                            });
                            match kept.await.flatten() {
                                Some(true) => Some(Card::Ready(file)),
                                Some(false) => None,
                                None => Some(Card::Missing),
                            }
                        }
                        None => Some(Card::Missing),
                    };
                    let next = bench.update(cx, |bench, cx| {
                        let next = {
                            let mut cards = bench.library.cards.borrow_mut();
                            match card {
                                Some(card) => cards.known.insert(key, card),
                                None => cards.known.remove(&key),
                            };
                            let active = bench.screen() == Some(Screen::Library)
                                && !bench.library.is_reading();
                            if !active {
                                cards.waiting.clear();
                                cards.in_flight = cards.in_flight.saturating_sub(1);
                                None
                            } else if let Some(next) = cards.next() {
                                Some(next)
                            } else {
                                cards.in_flight = cards.in_flight.saturating_sub(1);
                                None
                            }
                        };
                        bench.parts.redraw_stage(cx);
                        next
                    });
                    match next {
                        Ok(Some(next)) => current = next,
                        _ => return,
                    }
                }
            })
            .detach();
        }
    }
}

/// Captures `id`'s local kept page directly at card resolution (960x600 JPEG) without an IPC
/// round-trip to core or persistent share-table churn.
async fn take(id: String, files: Arc<PageFiles>) -> Result<Vec<u8>, String> {
    let dir = pages_folder()
        .ok_or_else(|| "Sikemux has no folder to keep pages in".to_owned())?
        .to_path_buf();
    let (path, media, written_in) = sikemux_base::runtime::spawn_blocking(move || {
        let path = sikemux_pages::page_file(&dir, &id)?;
        let media = Some(sikemux_pages::media_folder(&dir, &id)).filter(|media| media.is_dir());
        let written_in = sikemux_pages::written_in(&dir, &id);
        Some((path, media, written_in))
    })
    .await
    .map_err(|error| error.to_string())?
    .ok_or_else(|| "that artifact could not be found".to_owned())?;
    files
        .engine()?
        .artifact_card_file_jpeg(&path, media.as_deref(), written_in.as_deref())
        .await
}

fn save_at(id: &str, dark: bool, file: &Path, jpeg: &[u8]) -> Option<bool> {
    sikemux_pages::keep_card_picture(pages_folder()?, id, dark, file, jpeg).ok()
}
