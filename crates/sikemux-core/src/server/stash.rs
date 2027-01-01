//! The account's Stash: what the person shared into Sikemux from another app, kept on the
//! accounts server for every device and host on the account. An item shared to one of this
//! host's chats lands in that chat's draft as soon as the host hears of it; any other waits
//! until the person attaches it from a composer.

use super::remote_image::PictureData;
use crate::server::changed::ChangedCore;
use crate::server::changed::What;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::stash::title;
pub use sikemux_calls::stash::{
    AttachStashParams, AttachedStash, SeeParams, StashItemParams, StashKept, StashPromptParams,
    StashedPrompt,
};
pub use sikemux_calls::stash::{ListParams, ShownStash, ShownStashItem, ShownStashLink};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use reqwest::Method;
use serde_json::json;
use sikemux_process::sync::Locked;
use sikemux_wire::protocol::ChatContext;

use crate::accounts::protocol::{
    AccountEvent, AccountEventType, StashItem, StashKind, StashList, StashSeen, StashTaken,
    StashTarget, StashUpdate,
};

use super::access::Peer;
use super::account::api::{as_host_on, host_request_on, host_send_on, Upload};
use super::changed::Topic;
use super::connection::blocking;
use super::drafts::Delivery;
use super::registry::ServerContext;
use super::{attachments, Core, CoreError, CoreResult};

mod cache;
mod deliver;
mod words;

use cache::*;
pub(crate) use deliver::*;
use words::*;

/// The most a stash item can hold, as the accounts server takes it.
const MAX_ITEM_BYTES: u64 = 25 * 1024 * 1024;
/// The largest picture fetched only to be shown small.
const MAX_PICTURE_BYTES: u64 = 8 * 1024 * 1024;

/// Strictly resolves the stash server for `peer`: remote `Peer::Device` callers route only to
/// their owning server (failing closed if unknown), never silently falling back to Cloud primary.
pub(crate) fn server_for_peer(core: &Core, peer: &Peer) -> CoreResult<Arc<ServerContext>> {
    match peer {
        Peer::Device { server_id, .. } => core
            .servers()
            .for_peer(server_id)
            .ok_or_else(|| CoreError::from(super::access::UNPAIRED)),
        _ => Ok(core.servers().personal_default()),
    }
}

/// One page of the account's stash, newest first; by default only what has not been used.
pub(crate) async fn list(core: &Core, peer: &Peer, params: ListParams) -> CoreResult<ShownStash> {
    let server = server_for_peer(core, peer)?;
    let state_arc = StashState::for_server(server.server_id.as_str());
    if server.remote.signed_in_api().is_none() {
        state_arc.locked().clear();
        return Ok(ShownStash::default());
    }
    let taken = params.taken.unwrap_or(StashTaken::False);
    let started_gen = state_arc.locked().generation();
    let mut list = page_on(core, &server, taken, params.cursor.as_deref()).await?;
    {
        let mut state = state_arc.locked();
        if taken == StashTaken::False {
            state.filter_untaken(started_gen, &mut list.items);
        }
        state.remember_list(&list.items);
    }
    let references: Vec<&str> = (list.items.iter())
        .flat_map(|item| item.links.iter().flatten())
        .map(|link| link.url.as_str())
        .filter(|url| sikemux_markdown::reference(url).is_some())
        .collect();
    let states = super::codehost::known_states(core, &references);
    let seen = list.seen_at.as_deref().and_then(epoch_ms);
    let items = (list.items.into_iter())
        .map(|item| {
            let fresh = match (seen, epoch_ms(&item.created_at)) {
                (Some(seen), Some(at)) => at > seen,
                _ => seen.is_none(),
            };
            shown_item(item, fresh, &states)
        })
        .collect();
    Ok(ShownStash {
        signed_in: true,
        items,
        cursor: list.cursor,
        seen_at: list.seen_at,
    })
}

fn epoch_ms(at: &str) -> Option<i128> {
    time::OffsetDateTime::parse(at, &time::format_description::well_known::Rfc3339)
        .ok()
        .map(|at| at.unix_timestamp_nanos())
}

/// Adds to an item what apps draw a text or prompt by: its words, and the `state` of each pull
/// request or issue it links to that `states` holds, by its address.
fn shown_item(
    mut item: StashItem,
    fresh: bool,
    states: &HashMap<String, String>,
) -> ShownStashItem {
    let title = title(&item);
    if !matches!(item.kind, StashKind::Text | StashKind::Prompt) {
        return ShownStashItem {
            item,
            title,
            fresh,
            links: None,
            words: None,
        };
    }
    let mut cut = Vec::new();
    let links = item.links.take().map(|links| {
        (links.into_iter())
            .map(|link| {
                let state = match sikemux_markdown::reference(&link.url) {
                    Some(_) => states.get(&link.url).cloned(),
                    None => {
                        cut.push(link.url.clone());
                        None
                    }
                };
                ShownStashLink { link, state }
            })
            .collect()
    });
    let words = words(item.text.as_deref().unwrap_or_default(), &mut cut);
    ShownStashItem {
        item,
        title,
        fresh,
        links,
        words: Some(words),
    }
}

async fn page_on(
    core: &Core,
    server: &ServerContext,
    taken: StashTaken,
    cursor: Option<&str>,
) -> CoreResult<StashList> {
    let taken = serde_json::to_value(taken)?;
    let mut path = format!("/v1/stash?taken={}", taken.as_str().unwrap_or("false"));
    if let Some(cursor) = cursor {
        path.push_str("&cursor=");
        path.extend(url::form_urlencoded::byte_serialize(cursor.as_bytes()));
    }
    as_host_on(core, server, Method::GET, &path, None).await
}

/// An item of the stash by its id, as the server writes it in a path.
fn item_path(id: &str) -> CoreResult<String> {
    let usable = !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|char| char.is_ascii_alphanumeric() || matches!(char, '-' | '_'));
    if !usable {
        return Err(CoreError::from("that is not an item of the stash"));
    }
    Ok(format!("/v1/stash/{id}"))
}

async fn item_on(core: &Core, server: &ServerContext, id: &str) -> CoreResult<StashItem> {
    let fetched: StashItem = as_host_on(core, server, Method::GET, &item_path(id)?, None).await?;
    StashState::for_server(server.server_id.as_str())
        .locked()
        .remember_item(&fetched);
    Ok(fetched)
}

async fn cached_or_fetch_item_on(
    core: &Core,
    server: &ServerContext,
    id: &str,
) -> CoreResult<StashItem> {
    if let Some(cached) = StashState::for_server(server.server_id.as_str())
        .locked()
        .get_item(id)
        .filter(is_complete_item)
    {
        return Ok(cached);
    }
    item_on(core, server, id).await
}

async fn take_on(core: &Core, server: &ServerContext, id: &str) -> CoreResult<()> {
    let path = item_path(id)?;
    let update = StashUpdate {
        note: None,
        taken: Some(true),
    };
    let body = Some(serde_json::to_value(update)?);
    let _: StashItem = as_host_on(core, server, Method::PATCH, &path, body).await?;
    Ok(())
}

/// Takes an item out of the account's stash for good, on every device.
pub(crate) async fn remove(core: &Core, peer: &Peer, params: StashItemParams) -> CoreResult<()> {
    let server = server_for_peer(core, peer)?;
    let server_id = server.server_id.as_str().to_owned();
    let forgotten = {
        let state_arc = StashState::for_server(&server_id);
        let mut state = state_arc.locked();
        state.clear_taken(&params.id);
        state.forget_item(&params.id)
    };
    if let Some(dir) = core.config().attachment_dir.clone() {
        let sid = server_id;
        let _ = blocking(move || {
            remove_cached_files_on(&dir, &sid, &forgotten);
            Ok(())
        })
        .await;
    }
    host_request_on(core, &server, Method::DELETE, &item_path(&params.id)?, None).await?;
    core.changed(What::Read(Topic::Stash));
    Ok(())
}

/// The person has seen the stash as it stood at `at`, the newest item they saw, on every device.
pub(crate) async fn see(core: &Core, peer: &Peer, params: SeeParams) -> CoreResult<StashSeen> {
    let server = server_for_peer(core, peer)?;
    let body = serde_json::to_value(StashSeen { at: params.at })?;
    let seen = as_host_on(core, &server, Method::PUT, "/v1/stash/seen", Some(body)).await?;
    core.changed(What::Read(Topic::Stash));
    Ok(seen)
}

/// The item's file, kept on this host for the person to open.
pub(crate) async fn keep(
    core: &Core,
    peer: &Peer,
    params: StashItemParams,
) -> CoreResult<StashKept> {
    let server = server_for_peer(core, peer)?;
    let item = cached_or_fetch_item_on(core, &server, &params.id).await?;
    if !has_file(&item) {
        return Err(CoreError::from("that item has no file"));
    }
    Ok(StashKept {
        path: download_on(core, &server, &item).await?,
    })
}

/// A picture in the stash, in base64, for an app to show small.
pub(crate) async fn picture(
    core: &Core,
    peer: &Peer,
    params: StashItemParams,
) -> CoreResult<PictureData> {
    let server = server_for_peer(core, peer)?;
    let item = cached_or_fetch_item_on(core, &server, &params.id).await?;
    let mime = item.mime.clone().unwrap_or_default();
    if item.kind != StashKind::Image || !mime.starts_with("image/") {
        return Err(CoreError::from("that item is not a picture"));
    }
    if item
        .size
        .is_some_and(|size| size as u64 > MAX_PICTURE_BYTES)
    {
        return Err(CoreError::from("that picture is too large to show small"));
    }
    let bytes = file_cached_on(core, &server, &item, MAX_PICTURE_BYTES).await?;
    Ok(PictureData {
        mime,
        data: STANDARD.encode(bytes),
    })
}

/// Puts a stash item in the draft of one of this host's chats, unsent, and marks it used; or
/// with `draft` false only keeps its file where the chat's agent can read it.
pub(crate) async fn attach(
    core: &Arc<Core>,
    peer: &Peer,
    params: AttachStashParams,
) -> CoreResult<AttachedStash> {
    let server = server_for_peer(core, peer)?;
    let non_agent = params.agent_id == sikemux_view::chat::START_COMPOSER;
    if !non_agent && core.workspaces().agent(&params.agent_id).is_none() {
        return Err(CoreError::from("that chat is no longer on this host"));
    }
    let item = cached_or_fetch_item_on(core, &server, &params.id).await?;
    if params.draft == Some(false) {
        let paths = files_on(core, &server, &item).await?;
        return Ok(AttachedStash::new(params.agent_id, paths));
    }
    let _delivering = Delivering::start(server.server_id.as_str(), &item.id)
        .ok_or_else(|| CoreError::from("that item is already on its way to a chat"))?;
    let paths = into_draft_on(core, &server, &item, &params.agent_id).await?;
    StashState::for_server(server.server_id.as_str())
        .locked()
        .mark_taken_in_flight(&item.id);
    core.changed(What::Read(Topic::Stash));
    let bg_core = core.clone();
    let bg_server = server.clone();
    let taken_id = item.id.clone();
    sikemux_base::runtime::spawn_task(async move {
        let state_arc = StashState::for_server(bg_server.server_id.as_str());
        match take_on(&bg_core, &bg_server, &taken_id).await {
            Ok(()) => {
                state_arc.locked().mark_taken_done(&taken_id);
            }
            Err(error) if error.to_string().contains("404") => {
                state_arc.locked().mark_taken_done(&taken_id);
            }
            Err(error) => {
                eprintln!("sikemux core: could not mark stash item {taken_id} taken: {error}");
                state_arc.locked().clear_taken(&taken_id);
                bg_core.changed(What::Read(Topic::Stash));
            }
        }
    });
    Ok(AttachedStash::new(params.agent_id, paths))
}

/// Downloads the item's file, when it has one, and adds it with the item's words to the
/// draft of `agent_id`'s chat.
async fn into_draft_on(
    core: &Arc<Core>,
    server: &Arc<ServerContext>,
    item: &StashItem,
    agent_id: &str,
) -> CoreResult<Vec<PathBuf>> {
    let paths = files_on(core, server, item).await?;
    let key = sikemux_view::chat::chat_draft_key(agent_id);
    let said = match item.kind {
        StashKind::Prompt => item.text.as_deref(),
        _ => None,
    };
    let words = [said, item.note.as_deref()]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|words| !words.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    let delivery = Delivery {
        paths: paths
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect(),
        context: context(item),
        words,
    };
    core.drafts().deliver(&key, delivery)?;
    super::drafts::changed(core, vec![key]);
    Ok(paths)
}

/// The item's files kept on this host: its own, or each of a prompt's.
async fn files_on(
    core: &Arc<Core>,
    server: &Arc<ServerContext>,
    item: &StashItem,
) -> CoreResult<Vec<PathBuf>> {
    match item.kind {
        StashKind::Prompt => {
            let attachments: Vec<StashItem> = item.attachments.iter().flatten().cloned().collect();
            if attachments.is_empty() {
                return Ok(Vec::new());
            }
            if let [only] = attachments.as_slice() {
                return Ok(vec![download_on(core, server, only).await?]);
            }
            let mut set = tokio::task::JoinSet::new();
            for (index, file) in attachments.into_iter().enumerate() {
                let core = core.clone();
                let server = server.clone();
                set.spawn(async move {
                    let path = download_on(&core, &server, &file).await?;
                    CoreResult::Ok((index, path))
                });
            }
            let mut ordered = Vec::new();
            while let Some(joined) = set.join_next().await {
                let pair = joined.map_err(|error| CoreError::from(error.to_string()))??;
                ordered.push(pair);
            }
            sikemux_base::sort::by_key(&mut ordered, |(index, _)| *index);
            Ok(ordered.into_iter().map(|(_, path)| path).collect())
        }
        _ if has_file(item) => Ok(vec![download_on(core, server, item).await?]),
        _ => Ok(Vec::new()),
    }
}

/// The most a prompt's text can be, as the accounts server takes it.
const MAX_PROMPT_CHARS: usize = 16_000;
const MAX_PROMPT_FILES: usize = 20;

struct PreparedUpload {
    name: String,
    mime: String,
    bytes: Vec<u8>,
}

/// Keeps what is written in `agent_id`'s draft, its files and the links it holds as one prompt
/// in the Stash, and empties the draft.
pub(crate) async fn stash_prompt(
    core: &Arc<Core>,
    peer: &Peer,
    params: StashPromptParams,
) -> CoreResult<StashedPrompt> {
    let server = server_for_peer(core, peer)?;
    if server.remote.signed_in_api().is_none() {
        return Err(CoreError::from("this host is not signed in"));
    }
    let _stashing = Stashing::start(&params.agent_id)
        .ok_or_else(|| CoreError::from("this prompt is already being stashed"))?;
    let key = sikemux_view::chat::chat_draft_key(&params.agent_id);
    let draft = core
        .drafts()
        .chat_draft(&params.agent_id)
        .ok_or_else(|| CoreError::from("there is nothing written to stash"))?;
    let extra = draft.extra.clone().unwrap_or_default();
    let files: Vec<PathBuf> = extra.attachments.iter().map(PathBuf::from).collect();
    let links = extra
        .context
        .iter()
        .map(|item| item.uri.as_str())
        .filter(|uri| uri.starts_with("https://") || uri.starts_with("http://"));
    let text = [draft.text.trim()]
        .into_iter()
        .chain(links)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    if text.is_empty() && files.is_empty() {
        return Err(CoreError::from("there is nothing written to stash"));
    }
    if text.chars().count() > MAX_PROMPT_CHARS {
        return Err(CoreError::from(
            "a stashed prompt can be at most 16,000 characters",
        ));
    }
    if files.len() > MAX_PROMPT_FILES {
        return Err(CoreError::from(
            "a stashed prompt can carry at most 20 files",
        ));
    }
    let prepared = read_uploads(files).await?;
    // Clear the draft ahead of network I/O so another stash trigger cannot read it twice and so
    // a new message typed while uploading is not overwritten when the upload finishes.
    core.drafts().set(&key, String::new(), None)?;
    super::drafts::changed(core, vec![key.clone()]);

    let body = json!({ "kind": "prompt", "text": text, "attachmentCount": prepared.len() });
    let mut prompt: StashItem =
        match as_host_on(core, &server, Method::POST, "/v1/stash", Some(body)).await {
            Ok(prompt) => prompt,
            Err(error) => {
                restore_draft_if_empty(core, &params.agent_id, &key, draft.text, draft.extra);
                return Err(error);
            }
        };
    let uploaded = match upload_all_on(core, &server, &prompt.id, prepared).await {
        Ok(uploaded) => uploaded,
        Err(error) => {
            if let Ok(path) = item_path(&prompt.id) {
                let _ = host_request_on(core, &server, Method::DELETE, &path, None).await;
            }
            restore_draft_if_empty(core, &params.agent_id, &key, draft.text, draft.extra);
            return Err(error);
        }
    };
    prompt.attachments = Some(uploaded);
    StashState::for_server(server.server_id.as_str())
        .locked()
        .remember_item(&prompt);
    core.changed(What::Read(Topic::Stash));
    Ok(StashedPrompt { id: prompt.id })
}

const MAX_STASH_NAME_UTF16: usize = 255;

/// Encodes a filename for `x-stash-name` so `decodeURIComponent` on the accounts server
/// recovers spaces and Unicode intact while meeting its 255 UTF-16 code unit and control-char rules.
fn encode_stash_name(raw: &str) -> String {
    let cleaned: String = raw.chars().filter(|ch| !ch.is_control()).collect();
    let trimmed = cleaned.trim();
    let base = if trimmed.is_empty() { "file" } else { trimmed };
    let fitted = clamp_stash_name(base, MAX_STASH_NAME_UTF16);
    let mut encoded = String::with_capacity(fitted.len());
    for byte in fitted.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(*byte as char);
            }
            _ => {
                use std::fmt::Write;
                let _ = write!(encoded, "%{byte:02X}");
            }
        }
    }
    encoded
}

fn clamp_stash_name(name: &str, max_utf16: usize) -> String {
    if name.encode_utf16().count() <= max_utf16 {
        return name.to_owned();
    }
    let ext = name
        .rfind('.')
        .filter(|&dot| dot > 0 && dot + 1 < name.len())
        .and_then(|dot| name.get(dot..))
        .filter(|ext| ext.encode_utf16().count() <= 32);
    let budget = max_utf16.saturating_sub(ext.map_or(0, |ext| ext.encode_utf16().count()));
    let mut out = String::new();
    let mut used = 0;
    for ch in name.chars() {
        let len = ch.len_utf16();
        if used + len > budget {
            break;
        }
        out.push(ch);
        used += len;
    }
    if let Some(ext) = ext {
        out.push_str(ext);
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        "file".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn restore_draft_if_empty(
    core: &Core,
    agent_id: &str,
    key: &str,
    text: String,
    extra: Option<sikemux_view::chat::DraftExtra>,
) {
    let still_empty = core.drafts().chat_draft(agent_id).is_none_or(|current| {
        current.text.is_empty() && current.extra.as_ref().is_none_or(|extra| extra.is_empty())
    });
    if still_empty && core.drafts().set(key, text, extra).is_ok() {
        super::drafts::changed(core, vec![key.to_owned()]);
    }
}

async fn read_uploads(files: Vec<PathBuf>) -> CoreResult<Vec<PreparedUpload>> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    blocking(move || {
        let mut prepared = Vec::with_capacity(files.len());
        for file in files {
            let size = std::fs::metadata(&file)
                .map_err(|error| CoreError::from(format!("{}: {error}", file.display())))?
                .len();
            if size > MAX_ITEM_BYTES {
                return Err(CoreError::from(format!(
                    "{} is larger than the 25 MB a stash item can be",
                    file.display()
                )));
            }
            let bytes = std::fs::read(&file)
                .map_err(|error| CoreError::from(format!("{}: {error}", file.display())))?;
            let mime = crate::http::mime_of(&file)
                .unwrap_or("application/octet-stream")
                .to_owned();
            let name = file
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "file".to_owned());
            prepared.push(PreparedUpload { name, mime, bytes });
        }
        Ok(prepared)
    })
    .await
}

async fn upload_all_on(
    core: &Arc<Core>,
    server: &Arc<ServerContext>,
    prompt_id: &str,
    prepared: Vec<PreparedUpload>,
) -> CoreResult<Vec<StashItem>> {
    if prepared.is_empty() {
        return Ok(Vec::new());
    }
    if prepared.len() == 1 {
        return match prepared.into_iter().next() {
            Some(one) => Ok(vec![upload_on(core, server, prompt_id, one).await?]),
            None => Ok(Vec::new()),
        };
    }
    let mut set = tokio::task::JoinSet::new();
    for (index, file) in prepared.into_iter().enumerate() {
        let core = core.clone();
        let server = server.clone();
        let id = prompt_id.to_owned();
        set.spawn(async move {
            let kept = upload_on(&core, &server, &id, file).await?;
            CoreResult::Ok((index, kept))
        });
    }
    let mut ordered = Vec::new();
    while let Some(joined) = set.join_next().await {
        let pair = joined.map_err(|error| CoreError::from(error.to_string()))??;
        ordered.push(pair);
    }
    sikemux_base::sort::by_key(&mut ordered, |(index, _)| *index);
    Ok(ordered.into_iter().map(|(_, item)| item).collect())
}

/// Sends one of a prompt's files to the Stash, as part of prompt `id`, and warms the local
/// disk cache with its bytes so taking the prompt back into a composer hits disk immediately.
async fn upload_on(
    core: &Core,
    server: &ServerContext,
    id: &str,
    file: PreparedUpload,
) -> CoreResult<StashItem> {
    let cache_bytes = file.bytes.clone();
    let upload = Upload {
        bytes: file.bytes,
        content_type: file.mime,
        headers: vec![
            ("x-stash-name", encode_stash_name(&file.name)),
            ("x-stash-prompt", id.to_owned()),
        ],
    };
    let response = host_send_on(core, server, Method::POST, "/v1/stash", Some(upload)).await?;
    let kept: StashItem = response
        .json()
        .await
        .map_err(|error| CoreError::from(format!("the accounts server answered badly: {error}")))?;
    if let Some(dir) = core.config().attachment_dir.clone() {
        let kept_id = kept.id.clone();
        let sid = server.server_id.as_str().to_owned();
        let _ = blocking(move || {
            write_cached_file_on(&dir, &sid, &kept_id, &cache_bytes);
            Ok(())
        })
        .await;
    }
    Ok(kept)
}

fn has_file(item: &StashItem) -> bool {
    matches!(
        item.kind,
        StashKind::Image | StashKind::Video | StashKind::File
    )
}

/// A link or text as a chip in the draft, which the message hands the agent with its words: a
/// link's title, address and description, or the text itself.
fn context(item: &StashItem) -> Option<ChatContext> {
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

async fn download_on(core: &Core, server: &ServerContext, item: &StashItem) -> CoreResult<PathBuf> {
    let dir = core
        .config()
        .attachment_dir
        .clone()
        .ok_or_else(|| CoreError::from("this host has nowhere to keep files"))?;
    let bytes = file_cached_on(core, server, item, MAX_ITEM_BYTES).await?;
    let name = item.name.clone().unwrap_or_default();
    let mime = item.mime.clone().unwrap_or_default();
    blocking(move || attachments::save_bytes(&dir, &name, &mime, &bytes)).await
}

/// Reads the item's bytes from the local stash cache when present; otherwise fetches them from the
/// accounts server and populates the cache.
async fn file_cached_on(
    core: &Core,
    server: &ServerContext,
    item: &StashItem,
    most: u64,
) -> CoreResult<Vec<u8>> {
    let sid = server.server_id.as_str().to_owned();
    if let Some(dir) = core.config().attachment_dir.clone() {
        let id = item.id.clone();
        let read_sid = sid.clone();
        if let Ok(Some(cached)) =
            blocking(move || Ok(read_cached_file_on(&dir, &read_sid, &id, most))).await
        {
            return Ok(cached);
        }
    }
    let bytes = file_on(core, server, item, most).await?;
    if let Some(dir) = core.config().attachment_dir.clone() {
        let id = item.id.clone();
        let copy = bytes.clone();
        let _ = blocking(move || {
            write_cached_file_on(&dir, &sid, &id, &copy);
            Ok(())
        })
        .await;
    }
    Ok(bytes)
}

/// The item's file, refused once it runs past `most` bytes.
async fn file_on(
    core: &Core,
    server: &ServerContext,
    item: &StashItem,
    most: u64,
) -> CoreResult<Vec<u8>> {
    let too_large = || CoreError::from("that item is larger than it may be here");
    if item.size.is_some_and(|size| size as u64 > most) {
        return Err(too_large());
    }
    let path = format!("{}/file", item_path(&item.id)?);
    let mut response = host_request_on(core, server, Method::GET, &path, None).await?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| CoreError::from(error.to_string()))?
    {
        if (bytes.len() + chunk.len()) as u64 > most {
            return Err(too_large());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::{clamp_stash_name, encode_stash_name, MAX_STASH_NAME_UTF16};

    #[test]
    fn encode_stash_name_uses_percent_20_strips_controls_and_clamps_preserving_extension() {
        assert_eq!(
            encode_stash_name("Dushyant recording (1).mp3"),
            "Dushyant%20recording%20%281%29.mp3"
        );
        assert_eq!(encode_stash_name("  \n\t\x00  "), "file");
        assert_eq!(encode_stash_name("track\r\nname.mp3"), "trackname.mp3");

        let long = format!("{}.mp3", "a".repeat(300));
        let clamped = clamp_stash_name(&long, MAX_STASH_NAME_UTF16);
        assert!(clamped.ends_with(".mp3"));
        assert!(clamped.encode_utf16().count() <= MAX_STASH_NAME_UTF16);
    }
}
