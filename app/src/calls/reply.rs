//! The composers outside a chat, each the chat's own, one line tall: the one a call is answered
//! with on its page, which sends the call's answer in place of a message, or with ⌘⏎ a note to
//! its asker that leaves the call open; the one under a call's card on the Work page, which only
//! writes such notes; and the one over an artifact on a desk, which writes one about the call
//! linking it, else to the desk's agent about it.

use std::rc::Rc;

use gpui_kit::{
    div, px, AnyElement, App, Context, Entity, IntoElement, ParentElement, SharedString, Styled,
    Window,
};
use sikemux_calls::call;
use sikemux_calls::chat::PromptChatParams;
use sikemux_view::calls::{AnswerCallParams, PersonCall};
use sikemux_view::chat::{ARTIFACT_URI, CALL_URI};
use sikemux_view::task_list::TaskOf;
use sikemux_wire::protocol::{ChatContext, FOR_AGENT_URI};

use super::page::{turns_down, ACCEPT};
use super::short_option_label;
use crate::chat::composer::Act;
use crate::chat::ComposerView;
use crate::icons::Icon;
use crate::theme::{self, radius_2, Tokens, SPACE_1H};
use crate::ui;
use crate::workbench::Workbench;

const CALL: &str = "call:";
const NOTE: &str = "note:";
const PAGE: &str = "page:";
const WORK: &str = "work:";

/// What a composer outside a chat writes about.
pub(crate) enum About<'a> {
    Call(&'a str),
    /// A call whose own card takes the answer, so what is written here leaves it open.
    Note(&'a str),
    /// Artifact `id` on the desk of `agent`.
    Page {
        id: &'a str,
        agent: &'a str,
    },
    /// Task `task` on the Work page, written to `agent`: its holder, else the chief.
    Work {
        task: &'a str,
        agent: &'a str,
    },
}

impl<'a> About<'a> {
    /// What the composer named `owner` writes about, when it is none of a chat's.
    pub(crate) fn of(owner: &'a str) -> Option<Self> {
        if let Some(call) = owner.strip_prefix(CALL) {
            return Some(Self::Call(call));
        }
        if let Some(call) = owner.strip_prefix(NOTE) {
            return Some(Self::Note(call));
        }
        if let Some(work) = owner.strip_prefix(WORK) {
            let (task, agent) = work.split_once(':')?;
            return Some(Self::Work { task, agent });
        }
        let (id, agent) = owner.strip_prefix(PAGE)?.split_once(':')?;
        Some(Self::Page { id, agent })
    }
}

/// What names the composer call `id` is answered with.
pub(crate) fn owner(id: &str) -> String {
    format!("{CALL}{id}")
}

/// What names the composer that writes notes on call `id`.
pub(crate) fn note_owner(id: &str) -> String {
    format!("{NOTE}{id}")
}

/// What names the composer over artifact `id` on the desk of `agent`.
pub(crate) fn page_owner(id: &str, agent: &str) -> String {
    format!("{PAGE}{id}:{agent}")
}

/// What names the composer that writes to `agent` about task `task`.
pub(crate) fn work_owner(task: u64, agent: &str) -> String {
    format!("{WORK}{task}:{agent}")
}

/// The composer named `owner`, with the draft, the files, the binding chip, and the menus.
pub(crate) fn composer(
    bench: &Workbench,
    owner: &str,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let about = About::of(owner)?;
    let on_send: Act = {
        let (this, owner) = (cx.weak_entity(), owner.to_owned());
        Rc::new(move |window: &mut Window, cx: &mut App| {
            this.update(cx, |bench, cx| bench.send(&owner, false, window, cx))
                .ok();
        })
    };
    let on_stop: Act = Rc::new(|_: &mut Window, _: &mut App| {});
    let (composer, offering) =
        crate::chat::drafting(bench, owner, "", String::new(), (on_send, on_stop), cx)?;
    let full_width = matches!(about, About::Call(_));
    let ask_in_chat = match about {
        About::Call(id) => bench
            .call_at(id)
            .filter(|(_, call)| !call.settles_on_a_pick())
            .map(|(_, call)| ask_in_chat(owner, call, cx)),
        _ => None,
    };
    let (header, summary, can_send_empty) = composer_binding(bench, owner, about, cx);
    let mut composer = composer.slim().can_send_empty(can_send_empty);
    if let Some(ask_in_chat) = ask_in_chat {
        composer = composer.answers(ask_in_chat);
    }
    if full_width {
        composer = composer.full_width();
    }
    if let Some(header) = header {
        composer = composer.header(header);
    }
    if let Some(summary) = summary {
        let t = Tokens::get(cx);
        let note = div()
            .min_w_0()
            .truncate()
            .text_size(theme::ui_text(11.5))
            .text_color(t.text_tertiary)
            .child(summary)
            .into_any_element();
        composer = composer.leading(note);
    }
    Some(crate::chat::mounted(owner, composer, offering, cx).into_any_element())
}

/// Whether `call` has a local agent chat that can receive an `Ask in chat` follow-up note.
pub(crate) fn can_follow_up(call: &PersonCall) -> bool {
    !call.settles_on_a_pick()
        && call.from_person.is_none()
        && !call.asker.agent_id.is_empty()
        && !call.asker.agent_id.starts_with("a2a-")
}

/// What `Ask in chat` does on the composer of `call`, when its asker has a chat to ask in.
fn ask_in_chat(owner: &str, call: &PersonCall, cx: &mut Context<Workbench>) -> Option<Act> {
    if call.asker.agent_id.is_empty() {
        return None;
    }
    let (this, owner) = (cx.weak_entity(), owner.to_owned());
    Some(Rc::new(move |window: &mut Window, cx: &mut App| {
        this.update(cx, |bench, cx| bench.send(&owner, true, window, cx))
            .ok();
    }))
}

fn on_work_chip(t: &Tokens) -> AnyElement {
    chip_row(context_chip(Icon::ListTodo, t!("On this work"), t))
}

fn chip_row(chip: AnyElement) -> AnyElement {
    div()
        .w_full()
        .pb(px(6.))
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .child(chip)
        .into_any_element()
}

fn context_chip(icon: Icon, text: impl Into<SharedString>, t: &Tokens) -> AnyElement {
    div()
        .h(px(22.))
        .px(px(8.))
        .flex()
        .items_center()
        .gap(px(5.))
        .rounded(radius_2())
        .bg(t.surface_hover.opacity(0.65))
        .border(theme::border())
        .border_color(t.line_soft)
        .text_size(theme::ui_text(11.5))
        .text_color(t.text_secondary)
        .child(ui::icon(icon, 11.5).text_color(t.text_tertiary))
        .child(text.into())
        .into_any_element()
}

/// [`context_chip`] for a note on a version a newer one has replaced, in the tint its switcher
/// wears.
fn older_version_chip(version: u64, t: &Tokens) -> AnyElement {
    div()
        .h(px(22.))
        .px(px(8.))
        .flex()
        .items_center()
        .gap(px(5.))
        .rounded(radius_2())
        .bg(t.warn.opacity(0.14))
        .text_size(theme::ui_text(11.5))
        .text_color(t.warn)
        .child(ui::icon(Icon::History, 11.5).text_color(t.warn))
        .child(t!("Commenting on v{version}", version = version))
        .into_any_element()
}

fn composer_binding(
    bench: &Workbench,
    owner: &str,
    about: About<'_>,
    cx: &App,
) -> (Option<AnyElement>, Option<SharedString>, bool) {
    let t = Tokens::get(cx);
    let (has_text, file_count) = match bench.composing(owner) {
        Some(composing) => (
            !composing.draft.read(cx).value().trim().is_empty(),
            composing.outgoing(cx).0.len(),
        ),
        None => (false, 0),
    };
    match about {
        About::Work { agent, .. } => {
            let name = (bench.agent_by_id(agent).and_then(|row| row.name)).unwrap_or_default();
            let sum = t!("Note to @{name}", name = name);
            (Some(on_work_chip(t)), Some(sum.into()), false)
        }
        About::Note(id) => {
            let sum = bench.call_at(id).map(|(_, call)| {
                t!("Note to @{name}, ask stays open", name = call.asker.name).into()
            });
            (Some(on_work_chip(t)), sum, false)
        }
        About::Page { id, agent } => {
            let older = (bench.pages.standing(id)).filter(|standing| standing.older);
            let chip = older.map(|standing| chip_row(older_version_chip(standing.version, t)));
            let sum = match bench.asked_about(id, agent, cx) {
                Some(call) => t!("Note to @{name}, ask stays open", name = call.asker.name),
                None => {
                    let name = bench
                        .agent_by_id(agent)
                        .and_then(|row| row.name)
                        .unwrap_or_else(|| "agent".to_owned());
                    t!("Note to @{name}", name = name)
                }
            };
            (chip, Some(sum.into()), false)
        }
        About::Call(id) => {
            let Some((_, call)) = bench.call_at(id) else {
                return (None, None, false);
            };
            let on_work = (bench.composing(owner)).is_some_and(|composing| composing.on_work);
            let cards = bench.calls.clone();
            let explicit = cards
                .read(cx)
                .chosen(call)
                .into_iter()
                .next()
                .and_then(|opt_id| call.options.iter().find(|opt| opt.id == opt_id));
            if call.is_work_request() || call.is_org_project_request() {
                let armed = cards.read(cx).effective_pick(call);
                let sum = armed
                    .filter(|_| has_text || file_count > 0)
                    .map(|armed| t!("Note goes with {label}", label = armed.label).into());
                return (None, sum, explicit.is_some());
            }
            (on_work.then(|| on_work_chip(t)), None, explicit.is_some())
        }
    }
}

/// What tells the asker of `call` that the message is about it and leaves it open, carried as
/// context so the transcript shows a chip instead of the call id.
/// Tells the agent a note goes to which teammates share the Work, as they only hear it from there.
fn also_on_it(teammates: &[String]) -> String {
    match teammates.is_empty() {
        true => String::new(),
        false => format!(
            "\nAlso on this work: {}. Pass on anything here meant for them.",
            teammates.join(", ")
        ),
    }
}

fn call_context(call: &PersonCall) -> ChatContext {
    let about = super::prose::plain_name(call).replace(['\r', '\n'], " ");
    let about = if about.trim().is_empty() {
        "Ask".to_owned()
    } else {
        about
    };
    let title = match about.char_indices().nth(240) {
        Some((cut, _)) => format!("{}…", about.get(..cut).unwrap_or(&about).trim_end()),
        None => about,
    };
    let text = format!(
        "{title}\nOn your call {} \"{title}\", which stays open.",
        call.id
    )
    .replace("</context", "&lt;/context");
    ChatContext {
        uri: format!("{CALL_URI}{}", call.id),
        text,
        title,
    }
}

impl Workbench {
    /// The composer named `owner`, made the first time it draws, its empty draft saying `hint`.
    pub(crate) fn reply_view(
        &mut self,
        owner: &str,
        hint: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ComposerView>> {
        if !self.chats.replies.contains_key(owner) {
            let mut made = self.new_composing(owner, window, cx);
            let page_key = match About::of(owner) {
                Some(About::Page { id, .. }) => Some(sikemux_view::chat::page_draft_key(id)),
                _ => None,
            };
            if let (Some(key), Some(drafts)) = (&page_key, self.feeds.this.drafts.as_ref()) {
                made.start_from_key(drafts, key, window, cx);
            }
            self.chats.replies.insert(owner.to_owned(), made);
            if page_key.is_some() {
                self.watch_drafts();
            }
            if let Some((paths, notes)) = self.chats.held_files.remove(owner) {
                self.attach_there(owner, paths, notes, window, cx);
            }
        }
        let composing = self.chats.replies.get_mut(owner)?;
        composing.on_work = false;
        composing.say(hint, cx);
        Some(composing.view.clone())
    }

    /// [`Self::reply_view`] as the Work page draws it.
    pub(crate) fn work_view(
        &mut self,
        owner: &str,
        hint: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ComposerView>> {
        let view = self.reply_view(owner, hint, window, cx)?;
        self.chats.replies.get_mut(owner)?.on_work = true;
        Some(view)
    }

    /// The agent the composer named `owner` writes to: a chat's own, a call's asker, or the one
    /// whose desk its artifact is on.
    pub(crate) fn written_to<'a>(&'a self, owner: &'a str) -> &'a str {
        match About::of(owner) {
            Some(About::Call(id) | About::Note(id)) => self
                .call_at(id)
                .map_or(owner, |(_, call)| call.asker.agent_id.as_str()),
            Some(About::Page { agent, .. } | About::Work { agent, .. }) => agent,
            None => owner,
        }
    }

    /// Whether call `id`'s composer holds words or attached files.
    pub(crate) fn composer_busy(&self, id: &str, cx: &App) -> bool {
        (self.composing(&owner(id))).is_some_and(|composing| {
            !composing.draft.read(cx).value().trim().is_empty()
                || !composing.outgoing(cx).0.is_empty()
        })
    }

    /// Whether the person's keys are in call `id`'s composer.
    pub(crate) fn typing_reply(&self, id: &str, window: &Window, cx: &App) -> bool {
        (self.chats.replies.get(&owner(id))).is_some_and(|composing| {
            let draft = gpui_kit::Focusable::focus_handle(composing.draft.read(cx), cx);
            draft.contains_focused(window, cx)
        })
    }

    /// Answers call `id` from its page.
    pub(crate) fn reply(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(composing) = self.chats.replies.get(&owner(id)) else {
            return self.go_with(id, cx);
        };
        let Some((_, call)) = self.call_at(id) else {
            return;
        };
        if call.settles_on_a_pick() {
            return self.take_request_call(id, None, window, cx);
        }
        let call = call.clone();
        let explicit = self.calls.read(cx).chosen(&call).into_iter().next();
        let words = composing.content(cx).text().trim().to_owned();
        let words = (!words.is_empty()).then_some(words);
        let paths = composing.outgoing(cx).0;
        let id_owned = id.to_owned();
        let (params, toast_msg) = match (explicit, words) {
            (None, None) => {
                let note = if !paths.is_empty() {
                    t!("Pick a choice or write a line to go with the files")
                } else {
                    t!("Pick one above, or write a line")
                };
                self.notify(crate::toast::info(note), cx);
                return;
            }
            (None, words) => (
                AnswerCallParams {
                    id: id_owned,
                    words,
                    paths,
                    ..AnswerCallParams::default()
                },
                t!(
                    "Sent to @{name} in your words · no pick",
                    name = call.asker.name
                ),
            ),
            (Some(option_id), note) => {
                let label = call
                    .options
                    .iter()
                    .find(|opt| opt.id == option_id)
                    .map(short_option_label)
                    .unwrap_or_else(|| option_id.clone());
                let toast = if note.is_some() {
                    t!("{label} + note · sent", label = label)
                } else {
                    t!("Chose {label}", label = label)
                };
                (
                    AnswerCallParams {
                        id: id_owned,
                        option: Some(option_id),
                        note,
                        paths,
                        ..AnswerCallParams::default()
                    },
                    toast,
                )
            }
        };
        self.emptied(&owner(id), window, cx);
        self.commit_call_undoable(params, toast_msg, cx);
    }

    /// Commits a 1-gesture pick (or explicitly selected option) from the Story Deck CTA with 3s Undo.
    pub(crate) fn commit_deck_pick(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some((_, call)) = self.call_at(id) else {
            return;
        };
        let call = call.clone();
        if self.calls.read(cx).waits_for_update(&call) {
            return;
        }
        let explicit = self.calls.read(cx).chosen(&call).into_iter().next();
        let picked = match explicit.as_deref() {
            Some(opt_id) => call.options.iter().find(|opt| opt.id == opt_id),
            None => self.calls.read(cx).effective_pick(&call),
        };
        let Some(opt) = picked else {
            return;
        };
        let label = short_option_label(opt);
        let toast = if explicit.is_none() {
            t!("Went with the pick: {label}", label = label)
        } else {
            t!("Chose {label}", label = label)
        };
        let params = AnswerCallParams {
            id: call.id.clone(),
            option: Some(opt.id.clone()),
            ..AnswerCallParams::default()
        };
        self.commit_call_undoable(params, toast, cx);
    }

    /// Answers a call about a teammate's request with `option`, or the one Return takes, and
    /// the note in its composer. It always names an option: the core reads words alone as a yes.
    pub(crate) fn take_request_call(
        &mut self,
        id: &str,
        option: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((_, call)) = self.call_at(id) else {
            return;
        };
        let call = call.clone();
        let picked = match option {
            Some(option) => call.options.iter().find(|kept| kept.id == option),
            None => self.calls.read(cx).effective_pick(&call),
        };
        let Some(picked) = picked else {
            return;
        };
        let who = (call.from_person.as_ref())
            .and_then(|person| person.name.split_whitespace().next())
            .unwrap_or_default();
        let toast = match (call.is_work_request(), picked.id.as_str()) {
            (_, "approve") if call.is_org_project_request() => t!("Approved").to_owned(),
            (_, "reject") if call.is_org_project_request() => t!("Rejected").to_owned(),
            (false, _) => t!("Marked as seen").to_owned(),
            (true, ACCEPT) => t!("Handed to @Chief").to_owned(),
            (true, id) if turns_down(id) => t!("Declined · {who} will hear", who = who),
            (true, _) => t!("Chose {label}", label = short_option_label(picked)),
        };
        let (note, paths) = match self.chats.replies.get(&owner(id)) {
            Some(composing) => {
                let words = composing.content(cx).text().trim().to_owned();
                (
                    (!words.is_empty()).then_some(words),
                    composing.outgoing(cx).0,
                )
            }
            None => (None, Vec::new()),
        };
        let params = AnswerCallParams {
            id: call.id.clone(),
            option: Some(picked.id.clone()),
            note,
            paths,
            ..AnswerCallParams::default()
        };
        self.emptied(&owner(id), window, cx);
        self.commit_call_undoable(params, toast, cx);
    }

    /// Sends what the composer named `owner` holds to the chat of call `id`'s asker as a note on
    /// the call, and leaves the call open.
    pub(crate) fn follow_up(
        &mut self,
        id: &str,
        owner: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(composing), Some((place, call))) =
            (self.chats.replies.get(owner), self.call_at(id))
        else {
            return;
        };
        let words = composing.content(cx).text().trim().to_owned();
        let (paths, mut context) = composing.outgoing(cx);
        if words.is_empty() && paths.is_empty() {
            return;
        }
        let asker = call.asker.clone();
        let mut about = call_context(call);
        let with = crate::work::teammates_on(
            self,
            &asker.agent_id,
            |item| item.call.as_deref() == Some(id),
            cx,
        );
        about.text.push_str(&also_on_it(&with));
        context.push(about);
        let params = PromptChatParams {
            paths,
            context,
            steer: self.steers_mid_turn(),
            ..PromptChatParams::new(asker.agent_id, words)
        };
        let to = crate::core::Target::new(&self.asks, place);
        self.send_aside(owner, params, to, asker.name, window, cx);
    }

    /// Sends what the composer named `owner` holds, its artifact attached: as a note on the call
    /// linking the artifact, which stays open, else to the agent whose desk the artifact is on.
    pub(crate) fn write_about_page(
        &mut self,
        owner: &str,
        primary: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(About::Page { id, agent }), Some(composing)) =
            (About::of(owner), self.chats.replies.get(owner))
        else {
            return;
        };
        let words = composing.content(cx).text().trim().to_owned();
        let (paths, mut context) = composing.outgoing(cx);
        if words.is_empty() && paths.is_empty() {
            return;
        }
        let title = (self.page_title(agent, id, cx))
            .or_else(|| self.pages.page(id).map(|page| page.title.clone()))
            .unwrap_or_default();
        context.push(ChatContext {
            uri: format!("{ARTIFACT_URI}{id}"),
            text: format!("Written over the artifact \"{title}\" (page id {id})."),
            title,
        });
        let (to, name) = match self.asked_about(id, agent, cx) {
            Some(call) if can_follow_up(&call) => {
                context.push(call_context(&call));
                (call.asker.agent_id, call.asker.name)
            }
            maybe_call => {
                if let Some(call) = maybe_call {
                    context.push(call_context(&call));
                }
                let name = self.agent_by_id(agent).and_then(|row| row.name);
                (agent.to_owned(), name.unwrap_or_default())
            }
        };
        let params = PromptChatParams {
            paths,
            context,
            steer: self.sends_as_steer(primary),
            ..PromptChatParams::new(to, words)
        };
        let at = self.chat_target(owner);
        self.send_aside(owner, params, at, name, window, cx);
    }

    /// Sends what the composer named `owner` holds to the agent it names, its task as context.
    pub(crate) fn write_about_work(
        &mut self,
        owner: &str,
        primary: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(About::Work { task, agent }), Some(composing)) =
            (About::of(owner), self.chats.replies.get(owner))
        else {
            return;
        };
        let words = composing.content(cx).text().trim().to_owned();
        let (paths, mut context) = composing.outgoing(cx);
        if words.is_empty() && paths.is_empty() {
            return;
        }
        let title = (self.feeds.at(&self.place()))
            .and_then(|feed| feed.task_list.as_ref())
            .and_then(|list| {
                (list.rows.iter())
                    .find(|row| matches!(row.of, TaskOf::Task { id } if id.to_string() == task))
            })
            .map(|row| row.title.clone())
            .unwrap_or_default();
        let with = crate::work::teammates_on(
            self,
            agent,
            |item| item.task.is_some_and(|id| id.to_string() == task),
            cx,
        );
        context.push(ChatContext {
            uri: format!("{FOR_AGENT_URI}work/{task}"),
            text: format!(
                "Written about task {task} \"{title}\" on the person's Work page.{}",
                also_on_it(&with)
            ),
            title,
        });
        let name = (self.agent_by_id(agent).and_then(|row| row.name)).unwrap_or_default();
        let params = PromptChatParams {
            paths,
            context,
            steer: self.sends_as_steer(primary),
            ..PromptChatParams::new(agent.to_owned(), words)
        };
        let at = self.chat_target(owner);
        self.send_aside(owner, params, at, name, window, cx);
    }

    /// Sends `params` to the agent called `name` without opening its chat, and empties the
    /// composer named `owner`, which takes its words back if they do not go.
    fn send_aside(
        &mut self,
        owner: &str,
        params: PromptChatParams,
        to: crate::core::Target,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(held) = (self.composing(owner)).map(|composing| composing.held(cx)) else {
            return;
        };
        let owner = owner.to_owned();
        let sent = to.request_typed::<call::PromptChat>(params);
        self.emptied(&owner, window, cx);
        cx.spawn_in(window, async move |bench, cx| {
            let answer = sent.await;
            let _ = bench.update_in(cx, |bench, window, cx| {
                let toast = match answer {
                    Ok(()) => crate::toast::info(t!("Sent to @{name}'s chat", name = name)),
                    Err(error) => {
                        let composing = bench.composing_mut(&owner);
                        if let Some(composing) = composing.filter(|it| it.is_empty(cx)) {
                            composing.put(held, window, cx);
                        }
                        crate::toast::error(error)
                    }
                };
                bench.notify(toast, cx);
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use sikemux_calls::call;
    use sikemux_view::calls::{AnswerCallParams, PersonCall};
    use sikemux_view::chat::{ChatConnection, ChatHead};
    use sikemux_view::layout::{Pane, PaneKind, SplitDir};
    use sikemux_wire::protocol::{ChatAttachment, ChatMark};

    use super::owner;
    use crate::chat::sync::tests::{chatting, settle};
    use crate::core::{Ask, ChatAttached, ChatNews, Update};
    use crate::hosts::Place;

    #[gpui::test]
    fn secondary_enter_in_work_request_reply_submits_answer_without_prompting_chat(
        cx: &mut gpui::TestAppContext,
    ) {
        let (bench, updates, mut asked, window) = chatting(cx);
        let idle = json!({
            "head": ChatHead {
                connection: ChatConnection::Ready,
                running: false,
                ..ChatHead::default()
            },
            "rows": [],
            "subagents": {},
            "olderBefore": null,
        });
        let attached = ChatAttached::from_wire(ChatAttachment::Live {
            view: idle,
            mark: ChatMark {
                feed: "f1".into(),
                seq: 1,
            },
        });
        for update in [
            Update::Connected("test".into()),
            Update::Chat("worker-1".into(), ChatNews::Attached(attached)),
        ] {
            updates.send(update).expect("window listens");
        }
        settle(window);

        let work_request: PersonCall = serde_json::from_value(json!({
            "id": "wr-1",
            "project": "/tmp/sikemux",
            "asker": { "agentId": "", "name": "Ankit", "cli": "", "chief": false },
            "fromPerson": { "member": "usr_ankit", "name": "Ankit" },
            "question": "Check the release checklist",
            "canHandBack": false,
            "state": "open",
            "options": [
                { "id": "accept", "label": "Hand to @Chief" },
                { "id": "decline", "label": "Decline" }
            ],
            "work": { "kind": "request", "files": [] },
            "raisedAt": 1,
            "shownIn": ["worker-1"],
        }))
        .expect("work request call");
        let agent_ask: PersonCall = serde_json::from_value(json!({
            "id": "ask-1",
            "project": "/tmp/sikemux",
            "asker": { "agentId": "worker-1", "name": "Worker", "cli": "claude", "chief": false },
            "question": "Ship now?",
            "canHandBack": false,
            "state": "open",
            "options": [
                { "id": "yes", "label": "Yes" },
                { "id": "no", "label": "No" }
            ],
            "raisedAt": 2,
            "shownIn": ["worker-1"],
        }))
        .expect("agent ask call");
        let forwarded_ask: PersonCall = serde_json::from_value(json!({
            "id": "fwd-1",
            "project": "/tmp/sikemux",
            "asker": { "agentId": "remote-agent-9", "name": "Remote", "cli": "claude", "chief": false },
            "fromPerson": { "member": "usr_ankit", "name": "Ankit" },
            "question": "Approve deploy?",
            "canHandBack": false,
            "state": "open",
            "options": [
                { "id": "yes", "label": "Yes" }
            ],
            "raisedAt": 3,
            "shownIn": ["worker-1"],
        }))
        .expect("forwarded ask call");

        let mut view = window.update(|_, cx| bench.read(cx).this_view().expect("view").clone());
        if let Some(project) = view.layout.projects.get_mut("p1") {
            if let Some(tab) = project.tabs.first_mut() {
                tab.pane = Pane::Split {
                    id: "s1".into(),
                    dir: SplitDir::Row,
                    panes: vec![
                        Pane::View {
                            id: "v1".into(),
                            kind: PaneKind::Agent,
                            target: "worker-1".into(),
                        },
                        Pane::View {
                            id: "d1".into(),
                            kind: PaneKind::Desk,
                            target: "worker-1".into(),
                        },
                    ],
                    sizes: vec![50, 50],
                };
            }
        }
        view.calls = vec![work_request, agent_ask, forwarded_ask];
        updates
            .send(Update::View(Place::This, Box::new(view)))
            .expect("window listens");
        settle(window);

        // Open the Asks desk page on the Work Request so its real reply composer is mounted.
        window.update(|_, cx| {
            bench.update(cx, |bench, cx| {
                bench.open_in_asks("wr-1", "worker-1", cx);
            });
        });
        settle(window);

        let wr_owner = owner("wr-1");
        window.update(|window, cx| {
            let draft = bench
                .read(cx)
                .composing(&wr_owner)
                .expect("work request reply composer mounted")
                .draft
                .clone();
            draft.update(cx, |draft, cx| {
                draft.focus(window, cx);
                draft.replace("Weve already completed it right?", window, cx);
            });
        });
        settle(window);
        while asked.try_recv().is_ok() {}

        window.simulate_keystrokes("secondary-enter");
        settle(window);

        let mut answered: Option<AnswerCallParams> = None;
        let mut prompted = false;
        while let Ok(ask) = asked.try_recv() {
            if let Ask::Request(method, _reply) = ask {
                if let Some(params) = method.params_of::<call::AnswerCall>() {
                    answered = Some(params);
                }
                if method.params_of::<call::PromptChat>().is_some() {
                    prompted = true;
                }
            }
        }
        assert!(
            !prompted,
            "Cmd+Enter in a work request reply composer must never call PromptChat"
        );
        let answered = answered.expect("Cmd+Enter must submit AnswerCall for work request");
        assert_eq!(answered.id, "wr-1");
        assert_eq!(answered.option.as_deref(), Some("accept"));
        assert_eq!(
            answered.note.as_deref(),
            Some("Weve already completed it right?")
        );
        let wr_draft = window.update(|_, cx| {
            bench
                .read(cx)
                .composing(&wr_owner)
                .expect("composer")
                .draft
                .read(cx)
                .value()
                .to_string()
        });
        assert!(
            wr_draft.is_empty(),
            "work request draft must clear on submit"
        );

        // Forwarded teammate ask has a remote agent_id: Cmd+Enter submits the answer directly.
        window.update(|_, cx| {
            bench.update(cx, |bench, cx| {
                bench.open_in_asks("fwd-1", "worker-1", cx);
            });
        });
        settle(window);
        let fwd_owner = owner("fwd-1");
        window.update(|window, cx| {
            let draft = bench
                .read(cx)
                .composing(&fwd_owner)
                .expect("forwarded reply composer mounted")
                .draft
                .clone();
            draft.update(cx, |draft, cx| {
                draft.focus(window, cx);
                draft.replace("Ship it", window, cx);
            });
        });
        settle(window);
        while asked.try_recv().is_ok() {}

        window.simulate_keystrokes("secondary-enter");
        settle(window);

        let mut fwd_answered: Option<AnswerCallParams> = None;
        let mut fwd_prompted = false;
        while let Ok(ask) = asked.try_recv() {
            if let Ask::Request(method, _reply) = ask {
                if let Some(params) = method.params_of::<call::AnswerCall>() {
                    fwd_answered = Some(params);
                }
                if method.params_of::<call::PromptChat>().is_some() {
                    fwd_prompted = true;
                }
            }
        }
        assert!(
            !fwd_prompted,
            "Cmd+Enter on a forwarded teammate ask must not PromptChat a remote agent id"
        );
        let fwd_answered =
            fwd_answered.expect("Cmd+Enter must submit AnswerCall for forwarded ask");
        assert_eq!(fwd_answered.id, "fwd-1");
        assert_eq!(fwd_answered.words.as_deref(), Some("Ship it"));

        // Local agent ask still routes Cmd+Enter to Ask in chat (PromptChat) and leaves the ask open.
        window.update(|_, cx| {
            bench.update(cx, |bench, cx| {
                bench.open_in_asks("ask-1", "worker-1", cx);
            });
        });
        settle(window);
        let ask_owner = owner("ask-1");
        window.update(|window, cx| {
            let draft = bench
                .read(cx)
                .composing(&ask_owner)
                .expect("agent ask reply composer mounted")
                .draft
                .clone();
            draft.update(cx, |draft, cx| {
                draft.focus(window, cx);
                draft.replace("Did CI pass?", window, cx);
            });
        });
        settle(window);
        while asked.try_recv().is_ok() {}

        window.simulate_keystrokes("secondary-enter");
        settle(window);

        let mut follow_up_agent: Option<String> = None;
        let mut ask_answered = false;
        while let Ok(ask) = asked.try_recv() {
            if let Ask::Request(method, _reply) = ask {
                if let Some(params) = method.params_of::<call::PromptChat>() {
                    follow_up_agent = Some(params.agent_id);
                }
                if method.params_of::<call::AnswerCall>().is_some() {
                    ask_answered = true;
                }
            }
        }
        assert!(
            !ask_answered,
            "Cmd+Enter on a local agent ask keeps the ask open as Ask in chat"
        );
        assert_eq!(follow_up_agent.as_deref(), Some("worker-1"));
    }
}
