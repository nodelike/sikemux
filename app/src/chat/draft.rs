//! A chat's draft as the core keeps it under `chat:<agent>`, so it outlives a restart and
//! follows the person to their other apps: its text, the chips set in it, and its files.
//! A draft from elsewhere replaces this one only while nothing was typed here since the two
//! last agreed, so the person's own words are never overwritten.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::input::InlineToken;
use gpui_kit::{App, Context, EntityInputHandler as _, Focusable, Window};
use sikemux_calls::call;
use sikemux_calls::drafts::SetDraftParams;
use sikemux_calls::params::AgentParams;
use sikemux_view::chat::{
    chat_draft_key, is_media_reply_uri, page_draft_key, quote_cut, reply_openings, reply_written,
    DraftExtra, DraftToken, REPLY_URI,
};
use sikemux_wire::protocol::ChatContext;

use super::{pills, Composing, Sent};
use crate::core::Target;
use crate::reads::Drafts;
use crate::workbench::Workbench;

/// How long typing rests before the draft is kept.
const PAUSE: Duration = Duration::from_millis(300);

/// The draft as the composer last agreed it with the core.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Kept {
    text: String,
    extra: DraftExtra,
}

/// The draft as `setDraft` takes it and `drafts` answers it.
fn kept(composing: &Composing, cx: &App) -> Kept {
    Kept::of(composing.held(cx))
}

impl Kept {
    pub fn of(held: Sent) -> Self {
        let tokens: Vec<DraftToken> = (held.content.tokens().iter())
            .map(|span| {
                let token = span.token();
                DraftToken {
                    start: span.range().start,
                    end: span.range().end,
                    id: token.id().to_string(),
                    label: Some(token.label().to_string()),
                }
            })
            .collect();
        let tracked = (held.tracked_context.into_iter())
            .filter(|(id, _)| tokens.iter().any(|token| &token.id == id))
            .collect();
        let attachments = (held.attachments.iter())
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        Self {
            text: held.content.text().to_string(),
            extra: DraftExtra {
                tokens,
                attachments,
                context: held.context,
                tracked,
                rest: Default::default(),
            },
        }
    }

    pub(super) fn text(&self) -> &str {
        &self.text
    }
}

/// A kept draft as the composer holds one; a chip that no longer matches its text is left
/// out rather than refusing the whole draft.
pub(super) fn restored(draft: &Kept) -> Sent {
    let tokens = draft.extra.tokens.iter().filter_map(|token| {
        let range = token.start..token.end;
        let written = draft.text.get(range.clone())?;
        let mut chip = InlineToken::new(token.id.clone(), written.to_owned());
        if let Some(label) = &token.label {
            chip = chip.with_label(label.clone());
        }
        Some((range, chip))
    });
    Sent {
        content: pills::with_tokens(draft.text.clone(), tokens),
        attachments: draft.extra.attachments.iter().map(PathBuf::from).collect(),
        context: draft.extra.context.clone(),
        tracked_context: draft
            .extra
            .tracked
            .iter()
            .map(|(id, context)| (id.clone(), context.clone()))
            .collect(),
    }
}

/// What `drafts` holds under `key`, shaped as `kept` shapes it.
fn held_key(drafts: &Drafts, key: &str) -> Kept {
    let draft = drafts.get(key);
    Kept {
        text: draft.map_or_else(String::new, |draft| draft.text.clone()),
        extra: draft
            .and_then(|draft| draft.extra.clone())
            .unwrap_or_default(),
    }
}

/// The core's revision of the draft under `key` in `drafts`.
fn rev_key(drafts: &Drafts, key: &str) -> u64 {
    drafts.get(key).map_or(0, |draft| draft.rev)
}

pub(crate) fn owner_draft_key(owner: &str) -> Option<String> {
    match crate::calls::reply::About::of(owner) {
        None => Some(chat_draft_key(owner)),
        Some(crate::calls::reply::About::Page { id, .. }) => Some(page_draft_key(id)),
        Some(
            crate::calls::reply::About::Call(_)
            | crate::calls::reply::About::Work { .. }
            | crate::calls::reply::About::Thoughts,
        ) => None,
    }
}

/// Saves of a draft the core has not answered yet. A read of the drafts that crossed one on the
/// way is older than the save, and would bring back the words it replaced.
#[derive(Clone, Default)]
pub struct Saving(Rc<Cell<u32>>);

impl Saving {
    pub fn on_its_way(&self) -> bool {
        self.0.get() > 0
    }

    pub fn save_future(
        &self,
        target: &Target,
        params: SetDraftParams,
    ) -> impl std::future::Future<Output = ()> + 'static {
        self.0.set(self.0.get() + 1);
        let saved = target.request_typed::<call::SetDraft>(params);
        let saving = self.0.clone();
        async move {
            if let Err(error) = saved.await {
                eprintln!("sikemux: the core did not keep a draft: {error}");
            }
            saving.set(saving.get() - 1);
        }
    }

    pub fn save(&self, target: &Target, params: SetDraftParams, cx: &App) {
        let fut = self.save_future(target, params);
        cx.foreground_executor().spawn(fut).detach();
    }
}

/// Takes the drafts the core keeps into every open chat composer (and artifact composer on this
/// host) that has not moved on.
pub fn take(
    chats: &mut super::Chats,
    drafts: &Drafts,
    elsewhere: bool,
    cx: &mut Context<Workbench>,
) -> bool {
    let mut arrived = false;
    let open = (chats.open.iter_mut())
        .filter(|(_, chat)| is_elsewhere(chat) == elsewhere)
        .filter_map(|(agent, chat)| Some((chat_draft_key(agent), chat.composer.as_mut()?)));
    for (key, composing) in open {
        arrived |= take_one(&key, composing, drafts, cx);
    }
    if !elsewhere {
        for (owner, composing) in chats.replies.iter_mut() {
            if let Some(crate::calls::reply::About::Page { id, .. }) =
                crate::calls::reply::About::of(owner)
            {
                arrived |= take_one(&page_draft_key(id), composing, drafts, cx);
            }
        }
    }
    arrived
}

fn take_one(
    key: &str,
    composing: &mut Composing,
    drafts: &Drafts,
    cx: &mut Context<Workbench>,
) -> bool {
    if composing.saving.on_its_way() || composing.is_stashing() {
        return false;
    }
    let draft = held_key(drafts, key);
    if draft == composing.synced {
        composing.read_rev = rev_key(drafts, key);
        return false;
    }
    let shown = kept(composing, cx);
    let untouched = match composing.arrived.take() {
        Some((_, was, _)) => shown == was,
        None => shown == composing.synced,
    };
    let mut arrived = false;
    if untouched {
        composing.arrived = Some((restored(&draft), shown, rev_key(drafts, key)));
        gpui_kit::App::notify(cx, composing.view.entity_id());
        arrived = true;
    }
    composing.synced = draft;
    arrived
}

/// Whether the chat runs on another host, whose core keeps its draft.
pub fn is_elsewhere(chat: &super::Chat) -> bool {
    *chat.target.place() != crate::hosts::Place::This
}

impl Workbench {
    /// The person began writing, so a new chat's agent starts while they write. A host whose
    /// core predates this answers that it does not know the method, which nobody needs to hear.
    pub fn began_writing(&self, agent: &str) {
        if crate::calls::reply::About::of(agent).is_some() {
            return;
        }
        drop(
            self.chat_target(agent)
                .request_typed::<call::Composing>(AgentParams {
                    agent_id: agent.to_owned(),
                }),
        );
    }

    /// Asks a new chat's agent again which models it offers, when the core's list may be out of
    /// date. A host whose core predates this does not know the method, which nobody needs to hear.
    pub fn read_models(&mut self, agent: &str) {
        if let Some(chat) = self.chats.open.get_mut(agent) {
            if chat.move_failed {
                chat.forget_choices();
                self.ask_chat(crate::core::ChatAsk::Restart {
                    agent: agent.to_owned(),
                    held: true,
                });
                return;
            }
        }
        drop(
            self.chat_target(agent)
                .request_typed::<call::ReadModels>(AgentParams {
                    agent_id: agent.to_owned(),
                }),
        );
    }

    /// Puts a token at the caret of `agent`'s draft that quotes `message`, all of it or the part
    /// `quoted` names, and puts the keys in the draft. Quoting the same words again takes their
    /// token out.
    pub fn reply_to(
        &mut self,
        agent: &str,
        message: &str,
        quoted: Quoted,
        quote: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(composing) = self.composing_mut(agent) else {
            return;
        };
        let uri = match quoted {
            Quoted::Part(part) => format!("{REPLY_URI}{message}#{part}"),
            Quoted::Answer | Quoted::Prompt => format!("{REPLY_URI}{message}"),
        };
        let draft = composing.draft.clone();
        let held = (draft.read(cx).tokens().iter())
            .find(|span| **span.token().id() == uri)
            .map(|span| span.range());
        match held {
            Some(range) => {
                composing.tracked_context.remove(&uri);
                draft.update(cx, |draft, cx| {
                    let value = draft.value();
                    let end = match value
                        .get(range.end..)
                        .is_some_and(|rest| rest.starts_with(' '))
                    {
                        true => range.end + 1,
                        false => range.end,
                    };
                    let utf16 = |at: usize| {
                        value
                            .get(..at)
                            .map_or(0, |text| text.encode_utf16().count())
                    };
                    draft.replace_text_in_range(
                        Some(utf16(range.start)..utf16(end)),
                        "",
                        window,
                        cx,
                    );
                });
            }
            None => {
                let title = if is_media_reply_uri(&uri) {
                    "Inline media"
                } else {
                    match quoted {
                        Quoted::Prompt => "Earlier prompt",
                        Quoted::Answer | Quoted::Part(_) => "Earlier answer",
                    }
                };
                return self.quote_inline(agent, uri, title, quote, window, cx);
            }
        }
        draft.read(cx).focus_handle(cx).focus(window, cx);
        self.typed_draft(agent, cx);
        self.redraw_composer(agent, cx);
    }

    /// Writes `quote` into `owner`'s draft at the caret as a reply chip carrying `uri`.
    pub(crate) fn quote_inline(
        &mut self,
        owner: &str,
        uri: String,
        title: &str,
        quote: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(composing) = self.composing_mut(owner) else {
            return;
        };
        let draft = composing.draft.clone();
        let quote = quote_cut(quote);
        let written: Vec<String> = (draft.read(cx).tokens().iter())
            .map(|span| span.token().text().to_string())
            .collect();
        let mut opening = String::new();
        for longer in reply_openings(&uri, &quote) {
            opening = longer;
            if !written.contains(&reply_written(&opening)) {
                break;
            }
        }
        let token = InlineToken::new(uri.clone(), reply_written(&opening)).with_label(opening);
        composing.tracked_context.insert(
            uri.clone(),
            ChatContext {
                uri,
                title: title.to_owned(),
                text: quote,
            },
        );
        draft.update(cx, |draft, cx| {
            let value = draft.value();
            let start = draft.selected_range().start;
            let spaced = (value.get(..start).unwrap_or_default().chars().next_back())
                .is_none_or(char::is_whitespace);
            if !spaced {
                draft.replace(" ", window, cx);
            }
            if let Err(error) = draft.replace_with_token(token, window, cx) {
                eprintln!("sikemux: a reply's token did not go into the draft: {error}");
            }
            draft.replace(" ", window, cx);
        });
        draft.read(cx).focus_handle(cx).focus(window, cx);
        self.typed_draft(owner, cx);
        self.redraw_composer(owner, cx);
    }

    /// Keeps `agent`'s draft once the person pauses.
    pub fn typed_draft(&mut self, agent: &str, cx: &mut Context<Self>) {
        let Some(composing) = self.composing_mut(agent) else {
            return;
        };
        let agent = agent.to_owned();
        composing._keeping = cx.spawn(async move |bench, cx| {
            cx.background_executor().timer(PAUSE).await;
            bench
                .update(cx, |bench, cx| bench.keep_draft(&agent, cx))
                .ok();
        });
    }

    /// Prepares a `SetDraft` RPC for `owner` when `draft` differs from `synced`, returning a
    /// future that completes once the core acknowledges the save so a following RPC (`StashPrompt`
    /// or `AttachStash`) observes the flushed draft without racing `saving`.
    pub(crate) fn flush_draft_future(
        &mut self,
        owner: &str,
        draft: Kept,
        _cx: &mut Context<Self>,
    ) -> Option<impl std::future::Future<Output = ()> + 'static> {
        let key = owner_draft_key(owner)?;
        let is_page = matches!(
            crate::calls::reply::About::of(owner),
            Some(crate::calls::reply::About::Page { .. })
        );
        let composing = self.composing_mut(owner)?;
        if draft == composing.synced {
            return None;
        }
        composing.synced = draft.clone();
        let params = SetDraftParams {
            key,
            text: draft.text,
            extra: (!draft.extra.is_empty()).then_some(draft.extra),
            rev: Some(composing.read_rev),
        };
        let saving = composing.saving.clone();
        let target = if is_page {
            Target::here(&self.asks)
        } else {
            self.chat_target(owner)
        };
        Some(saving.save_future(&target, params))
    }

    /// Keeps `owner`'s draft with the core (chat drafts and per-artifact composer drafts).
    pub fn keep_draft(&mut self, owner: &str, cx: &mut Context<Self>) {
        let Some(key) = owner_draft_key(owner) else {
            return;
        };
        let is_page = matches!(
            crate::calls::reply::About::of(owner),
            Some(crate::calls::reply::About::Page { .. })
        );
        let Some(composing) = self.composing_mut(owner) else {
            return;
        };
        if composing.is_stashing() {
            return;
        }
        let draft = kept(composing, cx);
        if draft == composing.synced {
            return;
        }
        composing.synced = draft.clone();
        let params = SetDraftParams {
            key,
            text: draft.text,
            extra: (!draft.extra.is_empty()).then_some(draft.extra),
            rev: Some(composing.read_rev),
        };
        let saving = composing.saving.clone();
        let target = if is_page {
            Target::here(&self.asks)
        } else {
            self.chat_target(owner)
        };
        saving.save(&target, params, cx);
    }
}

impl Composing {
    /// Puts a draft that came from elsewhere in place, unless the person typed since.
    pub fn take_arrived(&mut self, window: &mut Window, cx: &mut App) {
        let Some((arrived, was, rev)) = self.arrived.take() else {
            return;
        };
        if kept(self, cx) == was {
            self.put(arrived, window, cx);
            self.read_rev = rev;
        }
    }

    /// Starts from the draft the core keeps for `agent`, when the composer is made.
    pub fn start_from(&mut self, drafts: &Drafts, agent: &str, window: &mut Window, cx: &mut App) {
        self.start_from_key(drafts, &chat_draft_key(agent), window, cx);
    }

    /// Starts from the draft the core keeps under `key`, when the composer is made.
    pub fn start_from_key(
        &mut self,
        drafts: &Drafts,
        key: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        let draft = held_key(drafts, key);
        self.put(restored(&draft), window, cx);
        self.synced = draft;
        self.read_rev = rev_key(drafts, key);
    }

    pub(crate) fn put(&mut self, draft: Sent, window: &mut Window, cx: &mut App) {
        self.attachments = pills::Files::of(draft.attachments, draft.content.tokens());
        self.draft
            .update(cx, |input, cx| input.set_value(draft.content, window, cx));
        self.context = draft.context;
        self.tracked_context = draft.tracked_context;
    }
}

/// What of a message a reply quotes.
#[derive(Clone, Copy)]
pub enum Quoted<'a> {
    /// All of the person's own prompt.
    Prompt,
    /// All of an agent's answer.
    Answer,
    /// One part of an agent's answer.
    Part(&'a str),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calls::reply;
    use sikemux_calls::drafts::Draft;

    #[test]
    fn owner_draft_key_maps_chats_and_artifacts_separately_per_page_id() {
        let multi_host = reply::page_owner("2ea6ad2134567890abcdef1234567890", "agent-chief");
        let dmg = reply::page_owner("787a928f34567890abcdef1234567890", "agent-chief");
        let call = reply::owner("call-123");

        assert_eq!(
            owner_draft_key(&multi_host).as_deref(),
            Some("page:2ea6ad2134567890abcdef1234567890")
        );
        assert_eq!(
            owner_draft_key(&dmg).as_deref(),
            Some("page:787a928f34567890abcdef1234567890")
        );
        assert_eq!(
            owner_draft_key("agent-chief").as_deref(),
            Some("chat:agent-chief")
        );
        assert_eq!(owner_draft_key(&call), None);

        let mut drafts = Drafts::default();
        drafts.insert(
            page_draft_key("2ea6ad2134567890abcdef1234567890"),
            Draft {
                text: "keep multi-host draft intact".into(),
                extra: None,
                rev: 7,
            },
        );
        drafts.insert(
            page_draft_key("787a928f34567890abcdef1234567890"),
            Draft {
                text: "dmg feedback".into(),
                extra: None,
                rev: 9,
            },
        );

        let multi_key = owner_draft_key(&multi_host).unwrap();
        let dmg_key = owner_draft_key(&dmg).unwrap();
        assert_eq!(
            held_key(&drafts, &multi_key).text(),
            "keep multi-host draft intact"
        );
        assert_eq!(rev_key(&drafts, &multi_key), 7);
        assert_eq!(held_key(&drafts, &dmg_key).text(), "dmg feedback");
        assert_eq!(rev_key(&drafts, &dmg_key), 9);
    }
}
