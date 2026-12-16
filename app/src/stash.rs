//! The account's Stash: what the person shared into Sikemux from other apps, kept on their
//! account for every device. It has a pane of its own; an item goes into
//! a chat's draft from the pane, by dragging it onto the chat, from the chip over a composer when
//! items are new, or with `&` in the draft. The chat's core puts it there.

use crate::chat::{AGENT, FILE, TRACKED};
use crate::ui::Clicks;
use crate::updates::bytes;
use sikemux_view::layout::OpenTab;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, img, px, AnyElement, App, Bounds, Context, Div, FontWeight, InteractiveElement,
    IntoElement, ObjectFit, ParentElement, Pixels, Point, SharedString, StatefulInteractiveElement,
    Styled, StyledImage, WeakEntity, Window,
};
use serde_json::json;
use sikemux_accounts::protocol::StashItem;
use sikemux_accounts::protocol::StashKind;
use sikemux_accounts::protocol::StashPreview;
use sikemux_calls::call;
use sikemux_calls::stash::AttachStashParams;
use sikemux_calls::stash::SeeParams;
use sikemux_calls::stash::ShownStashItem;
use sikemux_calls::stash::ShownStashLink;
use sikemux_calls::stash::StashItemParams;
use sikemux_calls::stash::StashPromptParams;

use crate::core::Target;
use crate::icons::Icon;
use crate::picture::{Picture, Remote};
use crate::theme::{
    self, Tokens, SPACE_0, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, SPACE_3H, SPACE_4,
    SPACE_5, SPACE_6, TEXT_2XS, TEXT_2XS_H, TEXT_3XS_H, TEXT_MD, TEXT_XS, TEXT_XS_H,
};
use crate::ui::{self, IconButton};
use crate::workbench::Workbench;
use sikemux_view::chat::SentContext;
use sikemux_view::layout::PaneKind;
use sikemux_wire::protocol::ChatContext;

pub(crate) const PENDING_ID_PREFIX: &str = "pending:";

pub(crate) fn is_pending_id(id: &str) -> bool {
    id.starts_with(PENDING_ID_PREFIX)
}

fn next_pending_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{PENDING_ID_PREFIX}{n}")
}

/// How long a stashed prompt can be put back from its composer.
const UNDO_FOR: std::time::Duration = std::time::Duration::from_secs(10);
/// The narrowest a card gets before the grid drops a column, and the gap between cards.
const MIN_CARD: f32 = 260.;
const GAP: f32 = 14.;
const PREVIEW: f32 = 132.;
/// How wide a card's picture is decoded, enough for the widest a card stretches to.
const PICTURE: f32 = 440.;
/// A tray row's square, and how tall the tray's rows grow before they scroll.
const THUMB: f32 = 44.;
const TRAY_TALL: f32 = 380.;
/// A tray row's words: their size, the height of each of their two lines, how many are laid out
/// at most, and the widest a pill among them grows.
const WORDS: f32 = 13.;
const LINE: f32 = 19.;
const WORDS_LAID: usize = 48;
const PILL_WIDEST: f32 = 260.;

#[derive(Clone)]
pub struct DraggedStash {
    pub id: String,
}

/// The stash as the core last read it.
pub struct Stash<'a> {
    pub signed_in: bool,
    pub items: &'a [ShownStashItem],
}

impl<'a> Stash<'a> {
    pub fn of(bench: &'a Workbench) -> Self {
        let read = bench.reads.stash.as_ref();
        Self {
            signed_in: read.is_some_and(|read| read.signed_in),
            items: read.map_or(&[][..], |read| read.items.as_slice()),
        }
    }

    /// The items stashed since the person last looked, on any device.
    pub fn new_items(&self) -> Vec<&'a ShownStashItem> {
        self.items.iter().filter(|shown| shown.fresh).collect()
    }

    /// How many items are new and still unused, for the count on the composer's button.
    pub fn fresh_count(&self) -> usize {
        match self.signed_in {
            true => self
                .new_items()
                .iter()
                .filter(|shown| shown.item.taken_at.is_none())
                .count(),
            false => 0,
        }
    }

    /// When the newest item was stashed, as the server wrote it.
    fn newest(&self) -> Option<&'a str> {
        self.items
            .iter()
            .map(|shown| shown.item.created_at.as_str())
            .max_by_key(|at| epoch_ms(at))
    }
}

fn epoch_ms(at: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(at)
        .ok()
        .map(|at| at.timestamp_millis())
}

pub use sikemux_calls::stash::title;

/// Where a link goes, how many files a prompt carries or how large a file is, then how long ago it
/// was stashed.
pub fn place(item: &StashItem) -> String {
    let what = match item.kind {
        StashKind::Link => (item.preview.as_ref().map(|preview| preview.site.as_str()))
            .filter(|site| !site.is_empty())
            .map(str::to_owned)
            .or_else(|| site_of(item.url.as_deref()?)),
        StashKind::Text => None,
        StashKind::Prompt => match item.attachments.as_ref().map_or(0, Vec::len) {
            0 => None,
            1 => Some(t!("1 file").to_owned()),
            files => Some(t!("{count} files", count = files)),
        },
        _ => size(item).map(bytes),
    };
    let ago = Some(crate::ui::time::ago_written(&item.created_at));
    [what, ago]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

/// The file's size in bytes, when the item has a file.
fn size(item: &StashItem) -> Option<u64> {
    item.size.and_then(|size| u64::try_from(size).ok())
}

fn site_of(url: &str) -> Option<String> {
    url::Url::parse(url).ok()?.host_str().map(str::to_owned)
}

/// Whether the item's title, note, link or text holds every word of `query`, ignoring case.
pub fn matches(item: &StashItem, query: &str) -> bool {
    let said = [
        Some(title(item)),
        item.note.clone(),
        item.url.clone(),
        item.text.clone(),
        item.preview.as_ref().map(|preview| preview.site.clone()),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" ")
    .to_lowercase();
    query
        .to_lowercase()
        .split(|c: char| c.is_whitespace() || c == '&')
        .filter(|word| !word.is_empty())
        .all(|word| said.contains(word))
}

/// The glyph of an item with no picture to show: its file's, or its kind's.
pub fn glyph(item: &StashItem, size: f32, cx: &App) -> AnyElement {
    let ink = Tokens::get(cx).text_tertiary;
    if item.kind == StashKind::File {
        if let Some(name) = &item.name {
            return crate::file_icons::glyph(name, size, cx);
        }
    }
    let icon = match item.kind {
        StashKind::Link => Icon::Globe,
        StashKind::Text => Icon::Text,
        StashKind::Prompt => Icon::Message,
        StashKind::Image => Icon::Image,
        StashKind::Video => Icon::Video,
        _ => Icon::File,
    };
    ui::icon(icon, size).text_color(ink).into_any_element()
}

/// The item's picture, or its page's, when it has one, which the core fetches.
fn picture(bench: &Workbench, item: &StashItem) -> Option<Picture> {
    if is_pending_id(&item.id) {
        return None;
    }
    let asks = bench.asks.clone();
    match item.kind {
        StashKind::Image => Some(Picture::Remote(Remote::stashed(item.id.clone(), asks))),
        StashKind::Link => Some(Picture::Remote(Remote::new(
            image_url(item.preview.as_ref())?.to_owned(),
            asks,
        ))),
        _ => None,
    }
}

fn image_url(preview: Option<&StashPreview>) -> Option<&str> {
    preview?.image_url.as_deref()
}

/// The item small, as a mark beside its words: its picture, else its glyph.
pub fn mark(bench: &Workbench, item: &StashItem, size: f32, cx: &App) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let tile = div()
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme::radius_1())
        .overflow_hidden()
        .bg(t.surface_raised);
    match picture(bench, item) {
        Some(shown) => {
            let fallback = glyph(item, size * 0.6, cx);
            let fallback = std::cell::RefCell::new(Some(fallback));
            tile.child(
                img(shown.source_at(px(size)))
                    .size(px(size))
                    .object_fit(ObjectFit::Cover)
                    .with_fallback(move || {
                        fallback
                            .borrow_mut()
                            .take()
                            .unwrap_or_else(|| div().into_any_element())
                    }),
            )
            .into_any_element()
        }
        None => tile.child(glyph(item, size * 0.66, cx)).into_any_element(),
    }
}

fn delivery_words(item: &StashItem) -> String {
    let said = match item.kind {
        StashKind::Prompt => item.text.as_deref(),
        _ => None,
    };
    [said, item.note.as_deref()]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|words| !words.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn delivery_context(item: &StashItem) -> Option<ChatContext> {
    match item.kind {
        StashKind::Link => {
            let url = item.url.as_deref()?;
            let preview = item.preview.as_ref();
            let title = preview
                .map(|preview| preview.title.trim())
                .filter(|title| !title.is_empty())
                .unwrap_or(url);
            let about = preview
                .map(|preview| preview.description.trim())
                .unwrap_or_default();
            let text = [title, url, about]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n");
            Some(ChatContext {
                uri: url.to_owned(),
                title: title.to_owned(),
                text,
            })
        }
        StashKind::Text => {
            let text = item.text.as_deref()?.trim();
            let title = text.lines().next().unwrap_or(text);
            Some(ChatContext {
                uri: format!("{}{}", sikemux_view::chat::STASH_URI, item.id),
                title: title.chars().take(80).collect(),
                text: text.to_owned(),
            })
        }
        _ => None,
    }
}

fn optimistic_prompt_item(temp_id: String, held: &crate::chat::Sent) -> ShownStashItem {
    let now = chrono::Utc::now().to_rfc3339();
    let links = held
        .context
        .iter()
        .map(|item| item.uri.as_str())
        .filter(|uri| uri.starts_with("https://") || uri.starts_with("http://"));
    let text = [held.content.text().trim()]
        .into_iter()
        .chain(links)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    let attachments = (!held.attachments.is_empty()).then(|| {
        held.attachments
            .iter()
            .enumerate()
            .map(|(index, path)| {
                let is_img = path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| {
                        crate::ui::path::IMAGE_EXTENSIONS
                            .contains(&ext.to_ascii_lowercase().as_str())
                    });
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned());
                StashItem {
                    id: format!("{temp_id}:att:{index}"),
                    kind: if is_img {
                        StashKind::Image
                    } else {
                        StashKind::File
                    },
                    url: None,
                    text: None,
                    note: None,
                    name,
                    mime: None,
                    size: None,
                    preview: None,
                    links: None,
                    attachments: None,
                    target: None,
                    from_device: None,
                    created_at: now.clone(),
                    taken_at: None,
                }
            })
            .collect()
    });
    let item = StashItem {
        id: temp_id,
        kind: StashKind::Prompt,
        url: None,
        text: Some(text.clone()),
        note: None,
        name: None,
        mime: None,
        size: None,
        preview: None,
        links: None,
        attachments,
        target: None,
        from_device: None,
        created_at: now,
        taken_at: None,
    };
    let item_title = title(&item);
    ShownStashItem {
        item,
        title: item_title,
        fresh: false,
        links: None,
        words: Some(text),
    }
}

impl Workbench {
    /// Puts the stash items `ids` in the draft of `agent`'s chat immediately (optimistically
    /// removing them from live stash state and inserting text/context into the composer on the
    /// click frame), then completes attachment delivery and server sync through the chat's core.
    pub fn add_from_stash(
        &mut self,
        agent: &str,
        ids: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ids: Vec<String> = ids
            .into_iter()
            .filter(|id| !is_pending_id(id) && !self.reads.is_stash_removing(id))
            .collect();
        if ids.is_empty() {
            return;
        }
        let mut taken_items: Vec<(String, Option<ShownStashItem>)> = Vec::with_capacity(ids.len());
        for id in &ids {
            let removed = self.reads.optimistic_remove_stash(id);
            taken_items.push((id.clone(), removed));
        }
        self.refresh_stash_trays(cx);

        let before = self.composing(agent).map(|composing| composing.held(cx));
        let mut applied_any = false;
        if let Some(composing) = self.composing_mut(agent) {
            let draft = composing.draft.clone();
            for (_, shown) in &taken_items {
                let Some(shown) = shown else { continue };
                let words = delivery_words(&shown.item);
                if !words.is_empty() && !draft.read(cx).value().contains(&words) {
                    crate::chat::append(&draft, &words, window, cx);
                    applied_any = true;
                }
                if let Some(ctx) = delivery_context(&shown.item) {
                    if !composing.context.iter().any(|held| held.uri == ctx.uri) {
                        composing.context.push(ctx);
                        applied_any = true;
                    }
                }
            }
        }
        let after_kept = self
            .composing(agent)
            .map(|composing| crate::chat::draft::Kept::of(composing.held(cx)));
        let flush = after_kept
            .clone()
            .and_then(|kept| self.flush_draft_future(agent, kept, cx));
        if applied_any {
            self.redraw_composer(agent, cx);
        }

        let target = self.chat_target(agent);
        let agent = agent.to_owned();
        let single_rollback = (ids.len() == 1 && applied_any)
            .then(|| before.zip(after_kept))
            .flatten();
        cx.spawn(async move |bench, cx| {
            if let Some(flush) = flush {
                flush.await;
            }
            for id in ids {
                let asked = target.request_typed::<call::AttachStash>(AttachStashParams {
                    id: id.clone(),
                    agent_id: agent.clone(),
                    draft: None,
                });
                let answer = asked.await;
                let rollback = single_rollback.clone();
                let agent_for_update = agent.clone();
                bench
                    .update(cx, |bench, cx| match answer {
                        Ok(attached) => {
                            bench.reads.finish_remove_stash(&id);
                            let mut added_file = false;
                            if let Some(composing) = bench.composing_mut(&agent_for_update) {
                                for path in &attached.paths {
                                    added_file |= composing.attach_path(path);
                                }
                            }
                            if added_file {
                                bench.redraw_composer(&agent_for_update, cx);
                            }
                        }
                        Err(error) => {
                            bench.reads.rollback_remove_stash(&id);
                            bench.refresh_stash_trays(cx);
                            if let Some((before_sent, expected_kept)) = rollback {
                                if let Some(composing) = bench.composing_mut(&agent_for_update) {
                                    let rev = composing.read_rev;
                                    composing.arrived = Some((before_sent, expected_kept, rev));
                                    bench.redraw_composer(&agent_for_update, cx);
                                }
                            }
                            let words = format!("Couldn't add that from your Stash: {error}");
                            bench.notify(crate::toast::error(words), cx);
                        }
                    })
                    .ok();
            }
        })
        .detach();
    }

    /// Keeps what is written in `agent`'s draft, and its files, as one prompt in the Stash, and
    /// empties the draft immediately with an in-flight guard so rapid double-triggers never
    /// create duplicate entries.
    pub fn stash_prompt(&mut self, agent: &str, window: &mut Window, cx: &mut Context<Self>) {
        if crate::calls::reply::About::of(agent).is_some() {
            return;
        }
        let Some(composing) = self.composing(agent) else {
            return;
        };
        if composing.is_stashing() || !composing.has_stashable(cx) {
            return;
        }
        let snapshot = composing.held(cx);
        let snapshot_kept = crate::chat::draft::Kept::of(snapshot.clone());
        let flush = self.flush_draft_future(agent, snapshot_kept, cx);

        if let Some(composing) = self.composing_mut(agent) {
            composing.stash = crate::chat::StashState::Stashing;
            composing.attachments.clear();
            composing.context.clear();
            composing.tracked_context.clear();
            composing.menu = None;
            composing.synced = crate::chat::draft::Kept::default();
            let draft = composing.draft.clone();
            draft.update(cx, |draft, cx| draft.set_value("", window, cx));
        }

        let temp_id = next_pending_id();
        let optimistic = optimistic_prompt_item(temp_id.clone(), &snapshot);
        self.reads.optimistic_add_stash(temp_id.clone(), optimistic);
        self.refresh_stash_trays(cx);
        self.redraw_composer(agent, cx);

        let target = self.chat_target(agent);
        let agent = agent.to_owned();
        cx.spawn(async move |bench, cx| {
            if let Some(flush) = flush {
                flush.await;
            }
            let answer = target
                .request_typed::<call::StashPrompt>(StashPromptParams {
                    agent_id: agent.clone(),
                })
                .await;
            bench
                .update(cx, |bench, cx| match answer {
                    Ok(kept) => {
                        let id = kept.id;
                        bench.reads.reconcile_add_stash(&temp_id, id.clone());
                        bench.refresh_stash_trays(cx);
                        if let Some(composing) = bench.composing_mut(&agent) {
                            composing.stash = crate::chat::StashState::Stashed {
                                id: id.clone(),
                                snapshot,
                            };
                        }
                        // Persist anything the person typed while the upload was in flight.
                        bench.keep_draft(&agent, cx);
                        bench.redraw_composer(&agent, cx);
                        bench.parts.redraw(&bench.parts.stage, cx);
                        let agent = agent.clone();
                        let undo_id = id;
                        cx.spawn(async move |bench, cx| {
                            cx.background_executor().timer(UNDO_FOR).await;
                            bench
                                .update(cx, |bench, cx| {
                                    if let Some(composing) =
                                        bench.composing_mut(&agent).filter(|composing| {
                                            matches!(
                                                &composing.stash,
                                                crate::chat::StashState::Stashed { id, .. }
                                                    if *id == undo_id
                                            )
                                        })
                                    {
                                        composing.stash = crate::chat::StashState::Idle;
                                        bench.redraw_composer(&agent, cx);
                                        bench.parts.redraw(&bench.parts.stage, cx);
                                    }
                                })
                                .ok();
                        })
                        .detach();
                    }
                    Err(error) => {
                        bench.reads.rollback_add_stash(&temp_id);
                        bench.refresh_stash_trays(cx);
                        if let Some(composing) = bench.composing_mut(&agent) {
                            composing.stash = crate::chat::StashState::Idle;
                            if composing.is_empty(cx) && composing.context.is_empty() {
                                composing.stage = crate::chat::ComposeStage::Returned(snapshot);
                            }
                        }
                        bench.redraw_composer(&agent, cx);
                        bench.parts.redraw(&bench.parts.stage, cx);
                        let words = format!("Couldn't stash this prompt: {error}");
                        bench.notify(crate::toast::error(words), cx)
                    }
                })
                .ok();
        })
        .detach();
    }

    /// Puts the prompt just stashed from `agent`'s draft back immediately, and takes it off the
    /// Stash in the background.
    pub fn unstash_prompt(
        &mut self,
        agent: &str,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let snapshot = self.composing_mut(agent).and_then(|composing| {
            match std::mem::take(&mut composing.stash) {
                crate::chat::StashState::Stashed {
                    id: stashed_id,
                    snapshot,
                } if stashed_id == id => Some(snapshot),
                _ => None,
            }
        });
        let can_restore_direct = snapshot.is_some()
            && self
                .composing(agent)
                .is_some_and(|composing| composing.is_empty(cx) && composing.context.is_empty());
        if let (true, Some(snapshot)) = (can_restore_direct, snapshot) {
            self.reads.optimistic_remove_stash(id);
            self.refresh_stash_trays(cx);
            if let Some(composing) = self.composing_mut(agent) {
                composing.put(snapshot, window, cx);
            }
            self.keep_draft(agent, cx);
            let removed_id = id.to_owned();
            let asked =
                self.chat_target(agent)
                    .request_typed::<call::RemoveStash>(StashItemParams {
                        id: removed_id.clone(),
                    });
            cx.spawn(async move |bench, cx| {
                let answer = asked.await;
                bench
                    .update(cx, |bench, cx| match answer {
                        Ok(()) => bench.reads.finish_remove_stash(&removed_id),
                        Err(error) => {
                            bench.reads.rollback_remove_stash(&removed_id);
                            bench.refresh_stash_trays(cx);
                            let words = format!("Couldn't put the prompt back: {error}");
                            bench.notify(crate::toast::error(words), cx);
                        }
                    })
                    .ok();
            })
            .detach();
            self.redraw_composer(agent, cx);
            self.parts.redraw(&self.parts.stage, cx);
            return;
        }
        self.add_from_stash(agent, vec![id.to_owned()], window, cx);
        let removed_id = id.to_owned();
        let asked = self
            .chat_target(agent)
            .request_typed::<call::RemoveStash>(StashItemParams {
                id: removed_id.clone(),
            });
        cx.spawn(async move |bench, cx| {
            if let Err(error) = asked.await {
                bench
                    .update(cx, |bench, cx| {
                        let words = format!("Couldn't put the prompt back: {error}");
                        bench.notify(crate::toast::error(words), cx)
                    })
                    .ok();
            }
        })
        .detach();
        self.redraw_composer(agent, cx);
        self.parts.redraw(&self.parts.stage, cx);
    }

    /// Takes stash item `id` off the account, on every device, updating open popovers at once.
    pub fn remove_from_stash(&mut self, id: &str, cx: &mut Context<Self>) {
        if is_pending_id(id) || self.reads.is_stash_removing(id) {
            return;
        }
        self.reads.optimistic_remove_stash(id);
        self.refresh_stash_trays(cx);
        let removed_id = id.to_owned();
        let asked = Target::here(&self.asks).request_typed::<call::RemoveStash>(StashItemParams {
            id: removed_id.clone(),
        });
        cx.spawn(async move |bench, cx| {
            let answer = asked.await;
            bench
                .update(cx, |bench, cx| match answer {
                    Ok(()) => bench.reads.finish_remove_stash(&removed_id),
                    Err(error) => {
                        bench.reads.rollback_remove_stash(&removed_id);
                        bench.refresh_stash_trays(cx);
                        let words = format!("Couldn't remove that from your Stash: {error}");
                        bench.notify(crate::toast::error(words), cx);
                    }
                })
                .ok();
        })
        .detach();
    }

    /// Opens a link in the browser, copies text, and opens a file in the app the system picks
    /// once this host has kept it.
    pub fn open_stash_item(&self, item: &StashItem, cx: &mut Context<Self>) {
        match item.kind {
            StashKind::Link => {
                if let Some(url) = &item.url {
                    cx.open_url(url);
                }
            }
            StashKind::Text | StashKind::Prompt => {
                let text = item.text.clone().unwrap_or_default();
                cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
                self.notify(crate::toast::success(t!("Copied")), cx);
            }
            _ => {
                let asked = crate::core::Target::here(&self.asks).request_typed::<call::StashFile>(
                    StashItemParams {
                        id: item.id.clone(),
                    },
                );
                cx.spawn(async move |bench, cx| match asked.await {
                    Ok(kept) => {
                        cx.update(|cx| cx.open_with_system(&kept.path));
                    }
                    Err(error) => {
                        bench
                            .update(cx, |bench, cx| {
                                let words = format!("Couldn't open that: {error}");
                                bench.notify(crate::toast::error(words), cx)
                            })
                            .ok();
                    }
                })
                .detach();
            }
        }
    }

    /// The person has seen everything in the stash, which every device then knows.
    pub fn see_stash(&mut self) {
        let Some(at) = Stash::of(self).newest().map(str::to_owned) else {
            return;
        };
        self.seen_stash_at(&at);
        // The ask is sent at once; the future only waits for an answer nobody needs.
        drop(
            crate::core::Target::here(&self.asks)
                .request_typed::<call::SeeStash>(SeeParams { at: at.clone() }),
        );
    }

    /// Opens the Stash's pane in the strip in front, and marks the stash seen.
    pub fn open_stash(&mut self) {
        if let Some(strip) = self.strip() {
            self.open_in_front(OpenTab::new(strip.at(), PaneKind::Stash, "stash"));
        }
        self.see_stash();
    }

    pub fn stash_in_front(&self) -> bool {
        self.tab()
            .and_then(|tab| crate::tabs::first_view(&tab.pane))
            .is_some_and(|(kind, _)| kind == PaneKind::Stash)
    }
}

/// Docked on a chat's composer, opened by its Stash button or by `&`: the newest items first, one
/// row each, the new ones tagged, to attach with a click or the keys; everything new at once; the
/// whole Stash; and stashing the prompt being written.
pub fn tray(
    bench: &Workbench,
    agent: &str,
    tray: &crate::chat::Tray,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let stash = Stash::of(bench);
    let fresh: Vec<String> = tray
        .fresh
        .iter()
        .filter(|id| stash.items.iter().any(|shown| shown.item.id == **id))
        .cloned()
        .collect();
    let link = |id: &'static str, words: String| {
        div()
            .id(id)
            .cursor_pointer()
            .text_size(theme::ui_text(TEXT_XS))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_secondary)
            .hover(move |link| link.text_color(t.text_primary))
            .child(words)
    };
    let add_new = (!fresh.is_empty() && tray.needle.is_empty()).then(|| {
        let (agent, ids) = (agent.to_owned(), fresh.clone());
        link(
            "stash-tray-add-new",
            t!("Add {count} new", count = ids.len()),
        )
        .clicks(cx.listener(move |bench, _, window, cx| {
            bench.add_from_stash(&agent, ids.clone(), window, cx);
            bench.dismiss_menu(&agent, cx);
        }))
    });
    let open = {
        let agent = agent.to_owned();
        link("stash-tray-open", t!("Open Stash ↗").to_owned()).clicks(cx.listener(
            move |bench, _, _, cx| {
                bench.dismiss_menu(&agent, cx);
                bench.open_stash();
            },
        ))
    };
    let head = div()
        .px(SPACE_1H)
        .pb(SPACE_2)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(ui::icon(Icon::Stash, 13.).text_color(t.text_tertiary))
        .child(
            ui::text(t!("STASH"), TEXT_3XS_H, FontWeight::SEMIBOLD)
                .letter_spacing(0.1)
                .text_color(t.text_tertiary),
        )
        .when(tray.total > 0, |head| {
            head.child(
                ui::text(tray.total.to_string(), TEXT_3XS_H, FontWeight::NORMAL)
                    .text_color(t.text_tertiary),
            )
        })
        .when(!tray.needle.is_empty(), |head| {
            head.child(
                ui::text(
                    t!("matching “{needle}”", needle = tray.needle),
                    TEXT_2XS_H,
                    FontWeight::NORMAL,
                )
                .text_color(t.text_tertiary),
            )
        })
        .child(div().flex_1())
        .children(add_new)
        .child(open);
    let body = if tray.items.is_empty() {
        let words = match (stash.signed_in, tray.needle.is_empty()) {
            (false, _) => t!("Sign in to Sikemux to keep what you share from your phone here."),
            (true, true) => t!("Nothing in your Stash yet. Share a link, a picture or a file to Sikemux from any app on your phone."),
            (true, false) => t!("Nothing in your Stash matches."),
        };
        div()
            .py(SPACE_3H)
            .text_size(theme::ui_text(TEXT_XS))
            .text_color(t.text_tertiary)
            .text_center()
            .child(words)
            .into_any_element()
    } else {
        let agents = crate::chat::named_agents(bench, agent);
        let rows = tray.items.iter().enumerate().map(|(index, item)| {
            let new = fresh.contains(&item.item.id);
            let picked = index == tray.selected;
            tray_row(bench, agent, index, item, picked, new, &agents, cx)
        });
        div()
            .id("stash-tray-rows")
            .track_scroll(&tray.scroll)
            .max_h(px(TRAY_TALL))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(SPACE_0)
            .children(rows)
            .into_any_element()
    };
    let stash_prompt = {
        let agent = agent.to_owned();
        let stashing = bench
            .composing(&agent)
            .is_some_and(crate::chat::Composing::is_stashing);
        let stashable = !stashing
            && bench
                .composing(&agent)
                .is_some_and(|composing| composing.has_stashable(cx));
        let label = if stashing {
            t!("Stashing…")
        } else {
            t!("Stash this prompt")
        };
        div()
            .id("stash-tray-prompt")
            .mt(SPACE_2)
            .mx(SPACE_1H)
            .pt(px(9.))
            .border_t(crate::theme::border())
            .border_color(t.line)
            .flex()
            .items_center()
            .gap(SPACE_2)
            .text_size(theme::ui_text(TEXT_XS))
            .text_color(if stashable {
                t.text_secondary
            } else {
                t.text_disabled
            })
            .when(stashable, |row| {
                row.hover(move |row| row.text_color(t.text_primary))
                    .clicks(cx.listener(move |bench, _, window, cx| {
                        bench.dismiss_menu(&agent, cx);
                        bench.stash_prompt(&agent, window, cx);
                    }))
            })
            .child(ui::icon(Icon::Stash, 13.).text_color(t.text_tertiary))
            .child(label)
            .child(div().flex_1())
            .child(ui::kbd("⌘S", cx))
    };
    div()
        .px(SPACE_2)
        .py(SPACE_3)
        .flex()
        .flex_col()
        .child(head)
        .child(body)
        .child(stash_prompt)
        .into_any_element()
}

/// A page an item links to, what the server read of it, and for a pull request or issue the
/// state the core knows it in.
#[derive(Clone, Copy)]
pub(crate) struct Page<'a> {
    url: &'a str,
    preview: Option<&'a StashPreview>,
    state: Option<&'a str>,
}

impl Page<'_> {
    fn title(&self) -> String {
        (self.preview.map(|preview| preview.title.trim()))
            .filter(|title| !title.is_empty())
            .map_or_else(|| bare_url(self.url), str::to_owned)
    }

    fn site(&self) -> String {
        (self.preview.map(|preview| preview.site.trim()))
            .filter(|site| !site.is_empty())
            .map(str::to_owned)
            .or_else(|| site_of(self.url))
            .unwrap_or_else(|| bare_url(self.url))
    }
}

fn bare_url(url: &str) -> String {
    url.trim_start_matches("https://")
        .trim_start_matches("http://")
        .to_owned()
}

/// A word of an item's text, or something it names, drawn as the chat draws its chip; a pull
/// request or issue in the colour of its state, when the core knows it.
pub(crate) enum Piece {
    Word(String),
    Pill {
        id: String,
        label: String,
        state: Option<String>,
    },
}

/// What a row shows of an item: its words, and what it carries besides them.
struct Said<'a> {
    words: Vec<Piece>,
    /// The page shown under the words, unless photos come first.
    lead: Option<Page<'a>>,
    /// The other pages, not to a pull request or issue, which the words name.
    pages: Vec<Page<'a>>,
    photos: Vec<&'a StashItem>,
    /// The files the words do not name.
    files: Vec<&'a StashItem>,
    /// The first agent the words name.
    agent: Option<String>,
}

fn said<'a>(shown: &'a ShownStashItem, agents: &[(String, String)]) -> Said<'a> {
    let item = &shown.item;
    let attachments: Vec<&StashItem> = item.attachments.iter().flatten().collect();
    let pages: Vec<Page> = match item.kind {
        StashKind::Link => (item.url.as_deref())
            .map(|url| Page {
                url,
                preview: item.preview.as_ref(),
                state: None,
            })
            .into_iter()
            .collect(),
        _ => (shown.links.iter().flatten())
            .map(|ShownStashLink { link, state }| Page {
                url: &link.url,
                preview: link.preview.as_ref(),
                state: state.as_deref(),
            })
            .collect(),
    };
    let text = shown.words.as_deref().unwrap_or_default();
    let names: Vec<String> = (attachments.iter())
        .filter_map(|file| file.name.clone())
        .collect();
    let context: Vec<SentContext> = (pages.iter())
        .map(|page| SentContext::new(page.url.to_owned(), String::new()))
        .collect();
    let named = crate::chat::named(text, &names, &context, agents);
    let words = pieces(text, &named, &pages);
    let (photos, files): (Vec<&StashItem>, Vec<&StashItem>) =
        (attachments.into_iter()).partition(|file| file.kind == StashKind::Image);
    let files = (files.into_iter())
        .filter(|file| {
            !(named.iter()).any(|mention| file.name.as_deref() == Some(mention.carried.as_str()))
        })
        .collect();
    let mut pages: Vec<Page> = (pages.into_iter())
        .filter(|page| sikemux_markdown::reference(page.url).is_none())
        .collect();
    let lead = (photos.is_empty() && !pages.is_empty()).then(|| pages.remove(0));
    let agent =
        (named.iter()).find_map(|mention| mention.id.strip_prefix(AGENT).map(str::to_owned));
    Said {
        words,
        lead,
        pages,
        photos,
        files,
        agent,
    }
}

/// The words the core made of an item's text, with what `named` names in them as pills. The
/// core leaves in only links to pull requests and issues: one a mention names goes, and any
/// other reads as GitHub writes it.
pub(crate) fn pieces(text: &str, named: &[crate::chat::Mention], pages: &[Page]) -> Vec<Piece> {
    let state_of = |url: &str| {
        (pages.iter())
            .find(|page| page.url == url)
            .and_then(|page| page.state.map(str::to_owned))
    };
    let mut marks: Vec<(usize, usize, Option<Piece>)> = Vec::new();
    for mention in named {
        let id = match mention.id.strip_prefix("image:") {
            Some(name) => format!("{FILE}{name}"),
            None => mention.id.clone(),
        };
        let pill = || Piece::Pill {
            id: id.clone(),
            label: mention.label.clone(),
            state: state_of(&mention.carried),
        };
        let self_delimited = mention.id.starts_with("image:")
            || mention.written.starts_with('[')
            || mention.written.starts_with('“');
        if self_delimited {
            let found = text.match_indices(mention.written.as_str());
            marks.extend(found.map(|(at, written)| (at, at + written.len(), Some(pill()))));
        } else {
            let found = crate::chat::find_mention_ranges(text, mention.written.as_str());
            marks.extend(
                found
                    .into_iter()
                    .map(|range| (range.start, range.end, Some(pill()))),
            );
        }
    }
    for page in pages {
        let carried = named.iter().any(|mention| mention.carried == page.url);
        let pill = || {
            let reference = sikemux_markdown::reference(page.url).filter(|_| !carried)?;
            let kind = match page.url.contains("/pull") || reference.contains('!') {
                true => "pull",
                false => "issue",
            };
            Some(Piece::Pill {
                id: format!("{TRACKED}{kind}:{}", page.url),
                label: reference,
                state: page.state.map(str::to_owned),
            })
        };
        let found = text.match_indices(page.url);
        marks.extend(found.map(|(at, url)| (at, at + url.len(), pill())));
    }
    marks.sort_by_key(|(at, end, _)| (*at, std::cmp::Reverse(*end)));
    let words = |text: &str| {
        text.split_whitespace()
            .map(|word| Piece::Word(word.to_owned()))
            .collect::<Vec<_>>()
    };
    let mut pieces = Vec::new();
    let mut from = 0;
    for (at, end, pill) in marks {
        if at < from || pieces.len() >= WORDS_LAID {
            continue;
        }
        pieces.extend(words(text.get(from..at).unwrap_or_default()));
        pieces.extend(pill);
        from = end;
    }
    pieces.extend(words(text.get(from..).unwrap_or_default()));
    pieces.truncate(WORDS_LAID);
    pieces
}

/// One item in the tray: a square with its picture or mark, its words over what it carries, and
/// how long ago it was stashed.
#[allow(clippy::too_many_arguments)]
fn tray_row(
    bench: &Workbench,
    agent: &str,
    index: usize,
    shown: &ShownStashItem,
    selected: bool,
    new: bool,
    agents: &[(String, String)],
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let item = &shown.item;
    let said = said(shown, agents);
    let words = match (said.words.is_empty(), said.lead) {
        (false, _) => sentence(Some(item.id.as_str()), &said.words, bench, &t, cx),
        (true, Some(page)) => sentence(None, &[Piece::Word(page.title())], bench, &t, cx),
        (true, None) => sentence(None, &[Piece::Word(name_of(item, &said))], bench, &t, cx),
    };
    let under = match (said.lead, item.kind) {
        (Some(page), _) => {
            let said_more = !said.words.is_empty();
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .min_w_0()
                    .child(favicon_small(bench, page, &t))
                    .child(
                        ui::text(
                            if said_more { page.title() } else { page.site() },
                            TEXT_2XS_H,
                            FontWeight::NORMAL,
                        )
                        .text_color(t.text_tertiary)
                        .truncate(),
                    ),
            )
        }
        (None, StashKind::File | StashKind::Video) => size(item).map(|size| {
            div().child(
                ui::text(
                    crate::ui::numbers::bytes(size),
                    TEXT_2XS_H,
                    FontWeight::NORMAL,
                )
                .text_color(t.text_tertiary),
            )
        }),
        _ => None,
    };
    let files = said.files.iter().map(|file| file_chip(file, &t));
    let pages = (!said.pages.is_empty()).then(|| pages_chip(bench, &said, &t));
    let chips = (!said.files.is_empty() || pages.is_some()).then(|| {
        div()
            .pt(SPACE_1)
            .flex()
            .flex_wrap()
            .gap(px(5.))
            .children(files)
            .children(pages)
    });
    let pending = is_pending_id(&item.id);
    let ago = if pending {
        Some(t!("Saving…").to_owned())
    } else {
        Some(crate::ui::time::ago_written(&item.created_at))
    };
    let agent = agent.to_owned();
    div()
        .id(("stash-tray-row", index))
        .flex()
        .items_start()
        .gap(SPACE_3)
        .p(SPACE_2)
        .rounded(theme::radius_2())
        .when(pending, |row| row.opacity(0.65))
        .when(!pending && selected, |row| row.bg(t.surface_chosen))
        .when(!pending, |row| {
            row.hover(move |row| row.bg(t.surface_chosen))
                .clicks(cx.listener(move |bench, _, window, cx| {
                    bench.take_choice(&agent, Some(index), window, cx)
                }))
        })
        .child(square(bench, item, &said, &t, cx))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(SPACE_0)
                .child(words)
                .children(under)
                .children(chips),
        )
        .child(
            div()
                .flex_none()
                .pt(SPACE_0)
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .when(new, |aside| {
                    aside.child(
                        div()
                            .px(px(5.))
                            .rounded(theme::radius_1())
                            .bg(t.accent)
                            .text_size(theme::ui_text(9.))
                            .font_weight(FontWeight::BOLD)
                            .letter_spacing(0.08)
                            .text_color(t.on_accent)
                            .child(t!("NEW")),
                    )
                })
                .children(ago.map(|ago| {
                    ui::text(ago, TEXT_2XS, FontWeight::NORMAL).text_color(t.text_tertiary)
                })),
        )
        .into_any_element()
}

/// What to call an item with no words of its own: its file's name, or how many photos it holds.
fn name_of(item: &StashItem, said: &Said) -> String {
    match (said.photos.len(), said.files.first()) {
        (0, Some(file)) => file.name.clone().unwrap_or_default(),
        (0, None) => title(item),
        (1, _) => t!("1 photo").to_owned(),
        (photos, _) => t!("{count} photos", count = photos),
    }
}

/// Where a row's words end early, on a count of the pills that did not fit in two lines, and how
/// wide the words were when it was worked out, by the item's id.
#[derive(Clone, Copy)]
struct Cut {
    kept: usize,
    hidden: usize,
    width: Pixels,
}

#[derive(Default)]
struct Cuts(std::collections::HashMap<String, Cut>);

impl gpui_kit::Global for Cuts {}

/// How wide the count that ends cut words is, at most.
const MORE: f32 = 32.;

/// Up to two lines of words, with what they name as the chat's chips. Words of the item `key` whose
/// pills run past the two lines end on a count of them, worked out once they are laid out.
pub(crate) fn sentence(
    key: Option<&str>,
    pieces: &[Piece],
    bench: &Workbench,
    t: &Tokens,
    cx: &App,
) -> AnyElement {
    let cut = key.and_then(|key| cx.try_global::<Cuts>()?.0.get(key).copied());
    let shown = cut.and_then(|cut| pieces.get(..cut.kept)).unwrap_or(pieces);
    let space = px(3.5);
    let pill_line = |pill: Div| {
        pill.h(theme::ui_text(LINE - 3.))
            .max_w(px(PILL_WIDEST))
            .text_size(theme::ui_text(TEXT_XS))
    };
    let laid = shown.iter().enumerate().map(|(at, piece)| {
        let held = matches!(
            shown.get(at + 1),
            Some(Piece::Word(next)) if next.starts_with([',', '.', ';', ':', '!', '?', ')'])
        );
        let gap = if held { px(0.) } else { space };
        match piece {
            Piece::Word(word) => div().mr(gap).child(word.clone()).into_any_element(),
            Piece::Pill { id, label, state } => {
                let mark = state.as_deref().and_then(|state| state_mark(id, state, t));
                pill_line(crate::chat::pill(id, label, mark, bench, cx))
                    .mr(gap)
                    .into_any_element()
            }
        }
    });
    let more = cut.map(|cut| {
        pill_line(div())
            .px(px(5.))
            .flex()
            .items_center()
            .rounded(theme::radius_2())
            .bg(t.surface_chosen)
            .text_color(t.text_secondary)
            .child(format!("+{}", cut.hidden))
    });
    let words = div()
        .flex()
        .flex_wrap()
        .items_center()
        .max_h(theme::ui_text(LINE * 2.))
        .overflow_hidden()
        .text_size(theme::ui_text(WORDS))
        .line_height(theme::ui_text(LINE))
        .text_color(t.text_primary)
        .children(laid)
        .children(more);
    let Some(key) = key.map(str::to_owned) else {
        return words.into_any_element();
    };
    let laid_out: Rc<Cell<Vec<Bounds<Pixels>>>> = Rc::default();
    let pills: Vec<bool> = (pieces.iter())
        .map(|piece| matches!(piece, Piece::Pill { .. }))
        .collect();
    let told = laid_out.clone();
    div()
        .w_full()
        .child(words.on_children_prepainted(move |bounds, _, _| told.set(bounds)))
        .on_children_prepainted(move |frame, window, cx| {
            let Some(frame) = frame.first() else {
                return;
            };
            let worked = cut_of(&laid_out.take(), &pills, frame, space);
            let fresh = match (cut, worked) {
                (Some(cut), _) if (cut.width - frame.size.width).abs() < px(0.5) => return,
                (Some(_), _) => None,
                (None, None) => return,
                (None, Some(worked)) => Some(worked),
            };
            let cuts = &mut cx.default_global::<Cuts>().0;
            match fresh {
                Some(fresh) => cuts.insert(key.clone(), fresh),
                None => cuts.remove(&key),
            };
            window.refresh();
        })
        .into_any_element()
}

/// Where words laid out in full in `frame` must end so every pill past their two lines is counted
/// at the end of the second: none when no pill falls past them.
fn cut_of(
    laid: &[Bounds<Pixels>],
    pills: &[bool],
    frame: &Bounds<Pixels>,
    space: Pixels,
) -> Option<Cut> {
    let mut lines = Vec::with_capacity(laid.len());
    let mut line = 0;
    let mut before: Option<&Bounds<Pixels>> = None;
    for bounds in laid {
        if before.is_some_and(|before| bounds.origin.x < before.origin.x) {
            line += 1;
        }
        lines.push(line);
        before = Some(bounds);
    }
    let mut kept = lines.iter().take_while(|line| **line < 2).count();
    let hidden = |kept: usize| (pills.iter().skip(kept)).filter(|pill| **pill).count();
    if hidden(kept) == 0 {
        return None;
    }
    let right = frame.origin.x + frame.size.width;
    let overflows =
        |last: &Bounds<Pixels>| last.origin.x + last.size.width + space + px(MORE) > right;
    while (kept.checked_sub(1).and_then(|last| laid.get(last))).is_some_and(overflows) {
        kept -= 1;
    }
    Some(Cut {
        kept,
        hidden: hidden(kept),
        width: frame.size.width,
    })
}

/// A pull request's or issue's glyph in the colour of `state`.
fn state_mark(id: &str, state: &str, t: &Tokens) -> Option<AnyElement> {
    let (glyph, ink, _) = match id
        .strip_prefix(TRACKED)
        .is_some_and(|kind| kind.starts_with("pull"))
    {
        true => crate::code_host_marks::pull_look(serde_json::from_value(json!(state)).ok()?, t),
        false if state == "notPlanned" => {
            crate::code_host_marks::issue_look("closed", Some("not_planned"), t)
        }
        false => crate::code_host_marks::issue_look(state, None, t),
    };
    Some(ui::icon(glyph, 13.).text_color(ink).into_any_element())
}

/// The row's square: its first photo, counted when there are more; its own picture or its page's;
/// the mark of the first agent it names; or its glyph.
fn square(bench: &Workbench, item: &StashItem, said: &Said, t: &Tokens, cx: &App) -> AnyElement {
    let asks = bench.asks.clone();
    let shown = (said.photos.first())
        .filter(|photo| !is_pending_id(&photo.id))
        .map(|photo| Picture::Remote(Remote::stashed(photo.id.clone(), asks.clone())))
        .or_else(|| picture(bench, item))
        .or_else(|| {
            let url = image_url(said.lead?.preview)?;
            Some(Picture::Remote(Remote::new(url.to_owned(), asks)))
        });
    let named = said.agent.as_deref().and_then(|id| bench.agent_by_id(id));
    let mark = |cx: &App| match &named {
        Some(agent) => agent.mark(20., cx),
        None => glyph(item, 20., cx),
    };
    let tile = div()
        .size(px(THUMB))
        .flex_none()
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme::radius_2())
        .overflow_hidden()
        .bg(t.surface_raised);
    let tile = match shown {
        Some(shown) => {
            let fallback = std::cell::RefCell::new(Some(mark(cx)));
            tile.child(
                img(shown.source_at(px(THUMB * 2.)))
                    .size(px(THUMB))
                    .object_fit(ObjectFit::Cover)
                    .with_fallback(move || {
                        fallback
                            .borrow_mut()
                            .take()
                            .unwrap_or_else(|| div().into_any_element())
                    }),
            )
        }
        None => tile.child(mark(cx)),
    };
    tile.when(said.photos.len() > 1, |tile| {
        tile.child(
            div()
                .absolute()
                .right(px(2.))
                .bottom(px(2.))
                .px(SPACE_1)
                .rounded(theme::radius_1())
                .bg(gpui_kit::black().opacity(0.6))
                .text_size(theme::ui_text(9.5))
                .font_weight(FontWeight::BOLD)
                .text_color(gpui_kit::white())
                .child(said.photos.len().to_string()),
        )
    })
    .into_any_element()
}

fn chip(t: &Tokens) -> Div {
    div()
        .h(px(22.))
        .px(SPACE_1H)
        .flex()
        .items_center()
        .gap(px(5.))
        .rounded(theme::radius_1())
        .bg(t.surface_chosen)
        .text_size(theme::ui_text(TEXT_2XS_H))
        .text_color(t.text_secondary)
        .whitespace_nowrap()
}

/// A file the words do not name: its type, then its name.
fn file_chip(file: &StashItem, t: &Tokens) -> Div {
    let name = file.name.as_deref().unwrap_or(t!("file"));
    let (stem, kind) = name
        .rsplit_once('.')
        .filter(|(stem, kind)| !stem.is_empty() && (1..=4).contains(&kind.len()))
        .map_or((name, None), |(stem, kind)| {
            (stem, Some(kind.to_uppercase()))
        });
    chip(t)
        .pl(px(3.))
        .children(kind.map(|kind| {
            div()
                .h(px(16.))
                .px(SPACE_1)
                .flex()
                .items_center()
                .rounded(px(3.))
                .bg(t.surface_raised)
                .border(crate::theme::border())
                .border_color(t.line)
                .text_size(theme::ui_text(8.5))
                .font_weight(FontWeight::BOLD)
                .letter_spacing(0.04)
                .text_color(t.text_primary)
                .child(kind)
        }))
        .child(div().max_w(px(180.)).truncate().child(stem.to_owned()))
}

/// The pages beyond the one under the words: their sites' icons, stacked, and how many.
fn pages_chip(bench: &Workbench, said: &Said, t: &Tokens) -> Div {
    let count = said.pages.len();
    let words = match (said.lead.is_some(), count) {
        (true, 1) => t!("+1 link").to_owned(),
        (true, count) => t!("+{count} links", count = count),
        (false, 1) => t!("1 link").to_owned(),
        (false, count) => t!("{count} links", count = count),
    };
    let icons = said.pages.iter().take(3).enumerate().map(|(at, page)| {
        div()
            .when(at > 0, |icon| icon.ml(px(-4.)))
            .size(px(16.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .bg(t.surface_raised)
            .border(crate::theme::border())
            .border_color(t.line)
            .overflow_hidden()
            .child(favicon_small(bench, *page, t))
    });
    chip(t).child(div().flex().children(icons)).child(words)
}

/// A page's site icon, small: the one the page names, else the site's `favicon.ico`, else a globe.
fn favicon_small(bench: &Workbench, page: Page, t: &Tokens) -> AnyElement {
    let site = crate::chat::site_icon(page.url, true, Icon::Globe, Some(&bench.asks), t);
    let Some(named) = page.preview.and_then(|preview| preview.icon_url.as_deref()) else {
        return site;
    };
    let shown = Picture::Remote(Remote::new(named.to_owned(), bench.asks.clone()));
    let fallback = std::cell::RefCell::new(Some(site));
    img(shown.source_at(px(14.)))
        .size(px(14.))
        .object_fit(ObjectFit::Contain)
        .with_fallback(move || {
            fallback
                .borrow_mut()
                .take()
                .unwrap_or_else(|| div().into_any_element())
        })
        .into_any_element()
}

/// A prompt's opening words over a row of its files' thumbnails.
fn prompt_preview(
    bench: &Workbench,
    item: &StashItem,
    inset: f32,
    size: f32,
    thumb: f32,
    t: &Tokens,
    cx: &App,
) -> AnyElement {
    let files = item.attachments.as_deref().unwrap_or_default();
    div()
        .size_full()
        .p(px(inset))
        .flex()
        .flex_col()
        .gap(SPACE_1H)
        .child(
            div()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .text_size(theme::ui_text(size))
                .line_height(theme::ui_text(size * 1.4))
                .text_color(t.text_secondary)
                .child(item.text.as_deref().unwrap_or_default().trim().to_owned()),
        )
        .when(!files.is_empty(), |preview| {
            preview.child(
                div().flex_none().flex().gap(SPACE_1).children(
                    files
                        .iter()
                        .take(6)
                        .map(|file| mark(bench, file, thumb, cx)),
                ),
            )
        })
        .into_any_element()
}

/// The Stash's pane: every item as a card with its preview, to add to a chat, open or remove,
/// or drag onto a chat.
pub fn pane(bench: &Workbench, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let stash = Stash::of(bench);
    let count = stash.items.len();
    let head = div()
        .flex_none()
        .px(SPACE_6)
        .pt(SPACE_5)
        .pb(SPACE_3H)
        .flex()
        .flex_col()
        .gap(SPACE_1)
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(ui::icon(Icon::Stash, 15.).text_color(t.text_secondary))
                .child(ui::text(t!("Stash"), 15., FontWeight::SEMIBOLD).text_color(t.text_primary))
                .when(stash.signed_in && count > 0, |head| {
                    head.child(
                        ui::text(count.to_string(), TEXT_XS, FontWeight::MEDIUM)
                            .text_color(t.text_tertiary),
                    )
                }),
        )
        .child(
            ui::text(
                t!("What you share to Sikemux from your phone. Add it to a chat, or drag it onto one."),
                TEXT_XS,
                FontWeight::NORMAL,
            )
            .text_color(t.text_tertiary),
        );
    let body = if !stash.signed_in || stash.items.is_empty() {
        empty(stash.signed_in, &t).into_any_element()
    } else {
        let columns = cx.try_global::<Columns>().map_or(2, |columns| columns.0);
        let cards: Vec<(AnyElement, f32)> = stash
            .items
            .iter()
            .enumerate()
            .map(|(at, shown)| (card(bench, at, &shown.item, cx), tall(&shown.item)))
            .collect();
        div()
            .id("stash-cards")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(SPACE_6)
            .pb(SPACE_6)
            .child(grid(cards, columns))
            .into_any_element()
    };
    ui::pane(cx)
        .child(
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(head)
                .child(div().h(px(1.)).mx(SPACE_6).mb(SPACE_4).bg(t.line))
                .child(body),
        )
        .into_any_element()
}

/// How many columns the stash's grid had room for when it was last drawn.
#[derive(Clone, Copy, PartialEq)]
struct Columns(u16);

impl gpui_kit::Global for Columns {}

/// Roughly how tall a card draws, for placing it in the shortest column: a compact link's is a
/// row, any other's has a picture.
fn tall(item: &StashItem) -> f32 {
    let noted = (item.note.as_deref()).is_some_and(|note| !note.trim().is_empty());
    match (compact(item), noted) {
        (true, true) => 128.,
        (true, false) => 106.,
        (false, _) if matches!(item.kind, StashKind::Text | StashKind::Prompt) => 352.,
        (false, _) => 372.,
    }
}

/// Whether the item is a link with no picture, which draws as a row.
fn compact(item: &StashItem) -> bool {
    item.kind == StashKind::Link && image_url(item.preview.as_ref()).is_none()
}

/// The cards in as many columns as fit, each column as wide as the others and each card going
/// under the shortest column so far, so short cards stack rather than leave gaps.
fn grid(cards: Vec<(AnyElement, f32)>, columns: u16) -> impl IntoElement {
    let mut stacks: Vec<(f32, Vec<AnyElement>)> =
        (0..columns.max(1)).map(|_| (0., Vec::new())).collect();
    for (card, tall) in cards {
        if let Some(shortest) = stacks.iter_mut().min_by(|a, b| a.0.total_cmp(&b.0)) {
            shortest.0 += tall + GAP;
            shortest.1.push(card);
        }
    }
    div()
        .w_full()
        .on_children_prepainted(|bounds, window, cx| {
            let Some(width) = bounds.first().map(|bounds| f32::from(bounds.size.width)) else {
                return;
            };
            let fit = Columns(((width + GAP) / (MIN_CARD + GAP)).floor().max(1.) as u16);
            if cx.try_global::<Columns>() != Some(&fit) {
                cx.set_global(fit);
                crate::ui::redraw_after_paint(window, cx);
            }
        })
        .child(
            div()
                .w_full()
                .flex()
                .items_start()
                .gap(px(GAP))
                .children(stacks.into_iter().map(|(_, cards)| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(GAP))
                        .children(cards)
                })),
        )
}

fn empty(signed_in: bool, t: &Tokens) -> Div {
    let (head, words) = match signed_in {
        true => (
            t!("Nothing in your Stash"),
            t!("Share a link, a picture or a file to Sikemux from any app on your phone. It waits here until you add it to a chat."),
        ),
        false => (
            t!("Your Stash is on your account"),
            t!("Sign in to Sikemux to keep what you share from your phone here."),
        ),
    };
    div()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(SPACE_1H)
        .pb(px(64.))
        .child(
            div()
                .size(px(40.))
                .mb(SPACE_1H)
                .flex()
                .items_center()
                .justify_center()
                .rounded(theme::radius_3())
                .bg(t.surface_raised)
                .border(crate::theme::border())
                .border_color(t.line)
                .child(ui::icon(Icon::Stash, 18.).text_color(t.text_tertiary)),
        )
        .child(ui::text(head, TEXT_MD, FontWeight::MEDIUM).text_color(t.text_primary))
        .child(
            div()
                .max_w(px(340.))
                .text_size(theme::ui_text(TEXT_XS_H))
                .line_height(theme::ui_text(18.))
                .text_color(t.text_tertiary)
                .text_center()
                .child(words),
        )
}

/// One item: its preview over its title, where it is from and its note, then what to do with it.
fn card(bench: &Workbench, at: usize, item: &StashItem, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let id = item.id.clone();
    let note = (item.note.as_deref())
        .map(str::trim)
        .filter(|note| !note.is_empty())
        .map(|note| format!("“{note}”"));
    let dragged = DraggedStash { id: id.clone() };
    let label: SharedString = title(item).into();
    let ghost = label.clone();
    let compact = compact(item);
    let words = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(SPACE_0)
        .when(
            !matches!(item.kind, StashKind::Text | StashKind::Prompt),
            |words| {
                words.child(
                    ui::text(label, TEXT_XS_H, FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .truncate(),
                )
            },
        )
        .child(
            ui::text(place(item), TEXT_3XS_H, FontWeight::NORMAL)
                .text_color(t.text_tertiary)
                .truncate(),
        );
    let body = match compact {
        true => div()
            .px(SPACE_3)
            .pt(SPACE_3)
            .flex()
            .items_center()
            .gap(SPACE_2H)
            .child(favicon(bench, item, &t, cx))
            .child(words.children(note.map(|note| {
                ui::text(note, TEXT_2XS_H, FontWeight::NORMAL)
                    .pt(px(3.))
                    .text_color(t.text_secondary)
                    .truncate()
            }))),
        false => div().px(SPACE_3).pt(SPACE_2H).child(
            words.child(
                ui::text(note.unwrap_or_default(), TEXT_2XS_H, FontWeight::NORMAL)
                    .h(px(19.))
                    .pt(px(3.))
                    .text_color(t.text_secondary)
                    .truncate(),
            ),
        ),
    };
    div()
        .id(("stash-card", at))
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .rounded(theme::radius_3())
        .overflow_hidden()
        .border(crate::theme::border())
        .border_color(t.line)
        .bg(t.surface_raised)
        .hover(move |card| card.border_color(t.border_strong))
        .on_drag(dragged, move |_: &DraggedStash, _: Point<Pixels>, _, cx| {
            crate::drag::ghost(ghost.clone(), cx)
        })
        .when(!compact, |card| card.child(preview(bench, item, &t, cx)))
        .child(body)
        .child(actions(bench, at, item, &id, cx))
        .into_any_element()
}

/// A link's site in a small tile: its icon when the site has one, else a globe.
fn favicon(bench: &Workbench, item: &StashItem, t: &Tokens, cx: &App) -> AnyElement {
    let tile = div()
        .size(px(32.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme::radius_2())
        .overflow_hidden()
        .bg(t.surface_sunken)
        .border(crate::theme::border())
        .border_color(t.line);
    let icon = item.url.as_deref().and_then(|url| {
        let url = url::Url::parse(url).ok()?;
        Some(format!(
            "{}://{}/favicon.ico",
            url.scheme(),
            url.host_str()?
        ))
    });
    match icon {
        Some(icon) => {
            let fallback = std::cell::RefCell::new(Some(glyph(item, 15., cx)));
            let shown = Picture::Remote(Remote::new(icon, bench.asks.clone()));
            tile.child(
                img(shown.source_at(px(18.)))
                    .size(px(18.))
                    .object_fit(ObjectFit::Contain)
                    .with_fallback(move || {
                        fallback
                            .borrow_mut()
                            .take()
                            .unwrap_or_else(|| div().into_any_element())
                    }),
            )
            .into_any_element()
        }
        None => tile.child(glyph(item, 15., cx)).into_any_element(),
    }
}

/// The top of a card: a photo or a page's picture filling it, a text's opening lines, or a
/// file's glyph.
fn preview(bench: &Workbench, item: &StashItem, t: &Tokens, cx: &App) -> AnyElement {
    let frame = div()
        .h(px(PREVIEW))
        .w_full()
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .bg(t.surface_sunken)
        .border_b(crate::theme::border())
        .border_color(t.line);
    let plain = |cx: &App| {
        let site = match item.kind {
            StashKind::Link => item.url.as_deref().and_then(site_of),
            StashKind::File | StashKind::Video | StashKind::Image => (item.name.as_deref())
                .and_then(|name| name.rsplit_once('.'))
                .map(|(_, extension)| extension.to_uppercase()),
            _ => None,
        };
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(SPACE_2)
            .child(glyph(item, 26., cx))
            .children(site.map(|site| {
                ui::text(site, TEXT_3XS_H, FontWeight::MEDIUM)
                    .letter_spacing(0.04)
                    .text_color(Tokens::get(cx).text_tertiary)
            }))
            .into_any_element()
    };
    if item.kind == StashKind::Prompt {
        return frame
            .child(prompt_preview(bench, item, 12., 12., 30., t, cx))
            .into_any_element();
    }
    if item.kind == StashKind::Text {
        let text = item.text.as_deref().unwrap_or_default().trim().to_owned();
        return frame
            .items_start()
            .justify_start()
            .p(SPACE_3)
            .child(
                div()
                    .h_full()
                    .overflow_hidden()
                    .text_size(theme::ui_text(TEXT_XS))
                    .line_height(theme::ui_text(17.))
                    .text_color(t.text_secondary)
                    .child(text),
            )
            .into_any_element();
    }
    match picture(bench, item) {
        Some(shown) => {
            let fallback = std::cell::RefCell::new(Some(plain(cx)));
            frame
                .child(
                    img(shown.source_at(px(PICTURE)))
                        .w_full()
                        .h(px(PREVIEW))
                        .object_fit(ObjectFit::Cover)
                        .with_fallback(move || {
                            fallback
                                .borrow_mut()
                                .take()
                                .unwrap_or_else(|| div().into_any_element())
                        }),
                )
                .into_any_element()
        }
        None => frame.child(plain(cx)).into_any_element(),
    }
}

/// Add to chat, into the chat in front or one picked from the open chats; Open; Remove.
fn actions(
    bench: &Workbench,
    at: usize,
    item: &StashItem,
    id: &str,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let agents: Vec<(String, String)> = bench.shown().map_or_else(Vec::new, |view| {
        view.workspace
            .agents
            .iter()
            .map(|agent| {
                let name = agent.name.clone().unwrap_or_else(|| agent.title.clone());
                (agent.id.clone(), name)
            })
            .collect()
    });
    let focused = bench
        .focused_agent()
        .and_then(|focused| agents.iter().find(|(agent, _)| agent == focused))
        .cloned();
    let this = cx.entity().downgrade();
    let chooser = move |agents: Vec<(String, String)>, id: String| {
        let this = this.clone();
        move |mut menu: gpui_kit::component::menu::PopupMenu,
              _: &mut Window,
              _: &mut Context<gpui_kit::component::menu::PopupMenu>| {
            for (agent, name) in &agents {
                let (agent, id, this) = (agent.clone(), id.clone(), this.clone());
                menu = menu.item(
                    gpui_kit::component::menu::PopupMenuItem::new(name.clone()).on_click(
                        move |_, window, cx| {
                            this.update(cx, |bench, cx| {
                                bench.add_from_stash(&agent, vec![id.clone()], window, cx)
                            })
                            .ok();
                        },
                    ),
                );
            }
            menu
        }
    };
    let button = || {
        ui::Button::new(("stash-add", at), t!("Add to chat"), ui::Variant::Outline).icon(Icon::Plus)
    };
    let add =
        match focused {
            Some((agent, name)) => {
                let others: Vec<(String, String)> = agents
                    .iter()
                    .filter(|(other, _)| *other != agent)
                    .cloned()
                    .collect();
                let picker = (!others.is_empty()).then(|| {
                    ui::menu_button(
                        ("stash-pick", at),
                        gpui_kit::Anchor::TopLeft,
                        IconButton::new(
                            ("stash-pick-face", at),
                            Icon::Chevron,
                            t!("Add to another chat"),
                        )
                        .small()
                        .turned(std::f32::consts::FRAC_PI_2),
                        chooser(others, id.to_owned()),
                    )
                });
                let id = id.to_owned();
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_0)
                    .child(button().tooltip(t!("Add to {name}", name = name)).on_click(
                        cx.listener(move |bench, _, window, cx| {
                            bench.add_from_stash(&agent, vec![id.clone()], window, cx)
                        }),
                    ))
                    .children(picker)
                    .into_any_element()
            }
            None if !agents.is_empty() => ui::menu_button(
                ("stash-choose", at),
                gpui_kit::Anchor::TopLeft,
                button(),
                chooser(agents, id.to_owned()),
            )
            .into_any_element(),
            None => button()
                .disabled(true)
                .tooltip(t!("Open a chat to add this to it"))
                .into_any_element(),
        };
    let (opened, removed) = (item.clone(), id.to_owned());
    let open_label = match item.kind {
        StashKind::Link => t!("Open in browser"),
        StashKind::Text | StashKind::Prompt => t!("Copy"),
        _ => t!("Open"),
    };
    let open_icon = match item.kind {
        StashKind::Text | StashKind::Prompt => Icon::Copy,
        StashKind::Link => Icon::Globe,
        _ => Icon::Eye,
    };
    div()
        .px(SPACE_2)
        .pt(SPACE_2H)
        .pb(SPACE_2)
        .flex()
        .items_center()
        .gap(SPACE_0)
        .child(add)
        .child(div().flex_1())
        .child(
            IconButton::new(("stash-open", at), open_icon, open_label)
                .small()
                .on_click(cx.listener(move |bench, _, _, cx| bench.open_stash_item(&opened, cx))),
        )
        .child(
            IconButton::new(("stash-remove", at), Icon::Trash, t!("Remove from Stash"))
                .small()
                .on_click(
                    cx.listener(move |bench, _, _, cx| bench.remove_from_stash(&removed, cx)),
                ),
        )
}

/// Takes stash items dropped on `agent`'s chat into its draft.
pub fn takes_drops(pane: Div, agent: &str, this: WeakEntity<Workbench>) -> Div {
    let agent = agent.to_owned();
    pane.on_drop(move |dropped: &DraggedStash, window: &mut Window, cx| {
        this.update(cx, |bench, cx| {
            bench.add_from_stash(&agent, vec![dropped.id.clone()], window, cx)
        })
        .ok();
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt_item(id: &str, text: Option<&str>, note: Option<&str>) -> StashItem {
        StashItem {
            id: id.to_owned(),
            kind: StashKind::Prompt,
            url: None,
            text: text.map(str::to_owned),
            note: note.map(str::to_owned),
            name: None,
            mime: None,
            size: None,
            preview: None,
            links: None,
            attachments: None,
            target: None,
            from_device: None,
            created_at: "2026-12-16T02:00:00Z".to_owned(),
            taken_at: None,
        }
    }

    #[test]
    fn optimistic_delivery_matches_core_words_and_context() {
        let prompt = prompt_item("p1", Some("  fix carousel  "), Some("with note"));
        assert_eq!(delivery_words(&prompt), "fix carousel\n\nwith note");
        assert!(delivery_context(&prompt).is_none());

        let link = StashItem {
            kind: StashKind::Link,
            url: Some("https://example.com/pr/1".to_owned()),
            note: Some("check this".to_owned()),
            preview: Some(StashPreview {
                title: "PR 1".to_owned(),
                description: "Details".to_owned(),
                image_url: None,
                icon_url: None,
                site: "example.com".to_owned(),
            }),
            ..prompt_item("l1", None, None)
        };
        assert_eq!(delivery_words(&link), "check this");
        let ctx = delivery_context(&link).expect("link context");
        assert_eq!(ctx.uri, "https://example.com/pr/1");
        assert_eq!(ctx.title, "PR 1");
        assert_eq!(ctx.text, "PR 1\n\nhttps://example.com/pr/1\n\nDetails");

        assert!(is_pending_id(&next_pending_id()));
        assert!(!is_pending_id("real-server-id"));
    }
}
