//! The chat's composer: what is being written and sent, its keys, the strip docked on it,
//! and the prompts and steering it sends.

use sikemux_view::layout::At;
use sikemux_view::layout::OpenTab;
use sikemux_view::prefs::PreferenceChange;
use std::cell::Cell;
use std::collections::HashMap;

use gpui_kit::component::input::{Copy, Cut, InputEvent, Position, TextareaState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AppContext, Context, Focusable, InteractiveElement, IntoElement, ParentElement, SharedString,
    Task, Window,
};
use sikemux_calls::call;
use sikemux_calls::chat::QueuedMessageParams as QueuedMessage;
use sikemux_view::chat::{ChatFailure, FailureKind};
use sikemux_view::prefs::MidTurnSend;
use sikemux_wire::protocol::PermissionMode;

use super::*;
use crate::calls::reply::About;
use crate::chat::{Answering, Chat, Question};
use crate::core::ChatAsk;
use crate::ui::list_picker::{Choose, Close, Next, Previous};
use crate::worktrees::switch::Switch;
use sikemux_calls::workspace::AgentPatch;

/// Puts `text` at the end of the draft after a blank line, keeping what it holds, chips
/// and all, with the caret after it.
pub(crate) fn append(draft: &Entity<TextareaState>, text: &str, window: &mut Window, cx: &mut App) {
    draft.update(cx, |draft, cx| {
        let held = draft.value();
        let kept = held.trim_end().len();
        let joined = if kept == 0 {
            text.to_owned()
        } else {
            format!("\n\n{text}")
        };
        draft.set_selected_range(kept..held.len(), cx);
        draft.replace(joined, window, cx);
    });
}

impl Workbench {
    /// The composer of the chat of agent `owner`, or the one outside a chat `owner` names.
    pub fn composing(&self, owner: &str) -> Option<&Composing> {
        match self.chats.open.get(owner) {
            Some(chat) => chat.composer.as_ref(),
            None => self.chats.replies.get(owner),
        }
    }

    pub fn composing_mut(&mut self, owner: &str) -> Option<&mut Composing> {
        if let Some(chat) = self.chats.open.get_mut(owner) {
            return chat.composer.as_mut();
        }
        self.chats.replies.get_mut(owner)
    }

    /// Empties `owner`'s composer once what it held has gone, and keeps it so.
    pub fn emptied(&mut self, owner: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(composing) = self.composing_mut(owner) else {
            return;
        };
        composing.attachments.clear();
        composing.context.clear();
        composing.tracked_context.clear();
        composing.menu = None;
        let draft = composing.draft.clone();
        draft.update(cx, |draft, cx| draft.set_value("", window, cx));
        self.keep_draft(owner, cx);
    }

    /// Every composer made, with what names it.
    pub fn composers(&self) -> impl Iterator<Item = (&str, &Composing)> {
        (self.chats.open.iter())
            .filter_map(|(agent, chat)| Some((agent.as_str(), chat.composer.as_ref()?)))
            .chain((self.chats.replies.iter()).map(|(owner, reply)| (owner.as_str(), reply)))
    }
}

/// A card over the composer the agent waits on the person for.
#[derive(Clone)]
pub(super) enum Waiting {
    Questions(Vec<Question>),
    Answered(Vec<Question>),
    Permission(Box<PermissionAsk>),
}

/// The draft and what it last said while empty.
pub struct Composing {
    pub draft: Entity<TextareaState>,
    /// Where the composer is drawn, apart from the chat around it.
    pub view: Entity<ComposerView>,
    pub hint: SharedString,
    /// Whether the Work page drew it last, where an ask's composer says whom it answers.
    pub on_work: bool,
    /// The ask ⌘⏎ settles from here, while a Work draws it under one.
    pub settles: Option<crate::calls::reply::Settles>,
    /// What the agent predicts the person sends next, while the empty draft offers it.
    pub suggested: Option<SharedString>,
    /// The suggestion the person turned away with Escape, which is not offered again.
    pub dismissed: Option<SharedString>,
    /// The files going out with the next message.
    pub attachments: super::pills::Files,
    /// Where the chat's core keeps each file sent to it from this host, so the same file
    /// dropped again while its copy is still going names that copy instead of sending it twice.
    pub kept_from: HashMap<PathBuf, PathBuf>,
    /// The file attached last and when, whose tile flashes as it comes in.
    pub fresh: Option<(PathBuf, std::time::Instant)>,
    /// The agents, files or commands offered for the word at the caret.
    pub menu: Option<mention::Menu>,
    /// Whether the model picker is open, so `/model` can open it.
    pub model_open: bool,
    pub focused: bool,
    pub mic: Entity<crate::voice::MicButton>,
    /// What the message carries besides its files: earlier chats it names, and issues and
    /// pages put with it, such as a code host's issue to work on.
    pub context: Vec<ChatContext>,
    /// The code host's open issues and pull requests, read the first time `#` or `!` is typed.
    pub tracked: Option<mention::Tracked>,
    /// What each `#12` or `!34` in the draft tells the agent, read once it was picked.
    pub tracked_context: HashMap<String, ChatContext>,
    /// Why the core turned down the last message, until the next is sent.
    pub refusal: Option<SharedString>,
    /// Whether `refusal` came from a transport disconnect and should clear on reconnect.
    pub refusal_transient: bool,
    /// Where a stash operation on this composer stands: idle, saving in flight, or just stashed
    /// with its snapshot so Undo can put it back immediately.
    pub stash: StashState,
    pub stage: ComposeStage,
    /// The draft as the core last kept it.
    pub synced: super::draft::Kept,
    /// The core's revision of the draft this one has taken in, which a save names so the core
    /// puts back what it added since.
    pub read_rev: u64,
    /// A draft typed in another app, with this draft as it was when that came, and its revision.
    pub arrived: Option<(Sent, super::draft::Kept, u64)>,
    pub saving: super::draft::Saving,
    pub _keeping: Task<()>,
    pub _heard: [Subscription; 1],
}

/// Where the message being sent stands.
#[derive(Default)]
pub enum ComposeStage {
    #[default]
    Writing,
    /// The core is starting the chat in a worktree, at `step`; the message goes once the chat
    /// is ready there when `sends`.
    Worktree { step: String, sends: bool },
    /// The message waits for `agent` to install, or its install failed under it.
    Installing { agent: String, state: Installing },
    /// The message as it was written, chips, files and all, until the core takes it.
    Sent(Sent),
    /// A turned-down message, going back into the draft when it next draws.
    Returned(Sent),
}

impl ComposeStage {
    /// Whether the message waits on the core or an install.
    pub fn waits(&self) -> bool {
        !matches!(self, ComposeStage::Writing | ComposeStage::Returned(_))
    }
}

/// Where stashing this composer's prompt stands.
#[derive(Default)]
pub enum StashState {
    #[default]
    Idle,
    Stashing,
    Stashed {
        id: String,
        snapshot: Sent,
    },
}

/// A message as the composer held it when it was sent.
#[derive(Clone)]
pub struct Sent {
    pub content: gpui_kit::base::input::InputContent,
    pub attachments: Vec<PathBuf>,
    pub context: Vec<ChatContext>,
    pub tracked_context: HashMap<String, ChatContext>,
}

impl Composing {
    /// Says `hint` while the draft is empty.
    pub fn say(&mut self, hint: SharedString, cx: &mut App) {
        if self.hint != hint {
            self.hint = hint;
            cx.notify(self.view.entity_id());
        }
    }

    /// Settles `ask` with ⌘⏎ from here on, or nothing.
    pub(crate) fn hold_ask(&mut self, ask: Option<crate::calls::reply::Settles>, cx: &mut App) {
        if self.settles != ask {
            self.settles = ask;
            cx.notify(self.view.entity_id());
        }
    }

    pub fn is_stashing(&self) -> bool {
        matches!(self.stash, StashState::Stashing)
    }

    /// Whether the composer has content that can be stashed as a prompt.
    pub fn has_stashable(&self, cx: &App) -> bool {
        !self.draft.read(cx).value().trim().is_empty()
            || !self.attachments.is_empty()
            || self
                .context
                .iter()
                .any(|item| item.uri.starts_with("https://") || item.uri.starts_with("http://"))
    }

    /// Adds a local attachment path when not already present, flashing its tile.
    pub(crate) fn attach_path(&mut self, path: &std::path::Path) -> bool {
        if self.attachments.iter().any(|held| held == path) {
            return false;
        }
        if self.attachments.add(path).is_some() {
            self.fresh = Some((path.to_path_buf(), std::time::Instant::now()));
            return true;
        }
        false
    }

    /// What the composer holds, to put back later.
    pub fn held(&self, cx: &App) -> Sent {
        Sent {
            content: self.content(cx),
            attachments: self.attachments.to_vec(),
            context: self.context.clone(),
            tracked_context: self.tracked_context.clone(),
        }
    }

    /// Whether nothing is written and no file is going.
    pub fn is_empty(&self, cx: &App) -> bool {
        self.draft.read(cx).value().is_empty() && self.attachments.is_empty()
    }

    pub fn set_refusal(&mut self, error: impl Into<SharedString>, transient: bool) {
        self.refusal = Some(error.into());
        self.refusal_transient = transient;
    }

    pub fn clear_refusal(&mut self) {
        self.refusal = None;
        self.refusal_transient = false;
    }

    pub fn clear_transient_refusal(&mut self) -> bool {
        if self.refusal_transient && self.refusal.is_some() {
            self.refusal = None;
            self.refusal_transient = false;
            return true;
        }
        false
    }
}

/// The composer's mic: it listens and then types what was said, and the first click turns
/// dictation on.
pub fn dictate(owner: &str, this: WeakEntity<Workbench>) -> crate::voice::Act {
    let owner = owner.to_owned();
    Rc::new(move |window, cx| {
        this.update(cx, |bench, cx| {
            let off = bench.voice.update(cx, |voice, cx| voice.toggle(&owner, cx));
            if off {
                crate::settings::set(bench, PreferenceChange::VoiceDictation(true));
                window.push_notification(
                    t!("Dictation is on. The speech model downloads once, about 600 MB, then click the microphone again."),
                    cx,
                );
            }
        })
        .ok();
    })
}

/// Backspace just after a chip selects it, as on the Mac, so only a second press removes it.
pub(super) fn select_chip(
    agent: &str,
    cx: &mut Context<Workbench>,
) -> impl Fn(&gpui_kit::component::input::Backspace, &mut Window, &mut App) {
    let (agent, this) = (agent.to_owned(), cx.weak_entity());
    move |_, _, cx| {
        let draft = this
            .update(cx, |bench, _| Some(bench.composing(&agent)?.draft.clone()))
            .ok()
            .flatten();
        let Some(draft) = draft else {
            return;
        };
        let chip = {
            let state = draft.read(cx);
            let cursor = state.cursor();
            state
                .selected_range()
                .is_empty()
                .then(|| {
                    state
                        .tokens()
                        .iter()
                        .map(|token| token.range())
                        .find(|range| range.end == cursor)
                })
                .flatten()
        };
        if let Some(range) = chip {
            draft.update(cx, |state, cx| state.set_selected_range(range, cx));
            cx.stop_propagation();
        }
    }
}

pub(super) fn recall<A: gpui::Action>(
    agent: &str,
    older: bool,
    cx: &mut Context<Workbench>,
) -> impl Fn(&A, &mut Window, &mut App) + use<A> {
    let (agent, this) = (agent.to_owned(), cx.weak_entity());
    move |_: &A, window: &mut Window, cx: &mut App| {
        let brought = this.update(cx, |bench, cx| {
            let chat = bench.chats.open.get_mut(&agent)?;
            let draft = chat.composer.as_ref()?.draft.clone();
            let typed = draft.read(cx).value().to_string();
            let prompt = chat.recall(older, &typed, cx)?;
            draft.update(cx, |draft, cx| draft.set_value(prompt, window, cx));
            bench.typed_draft(&agent, cx);
            Some(())
        });
        if !matches!(brought, Ok(Some(()))) {
            cx.propagate();
        }
    }
}

/// Puts the suggestion the empty draft offers into it, to change or send.
pub(super) fn take_suggestion(
    agent: &str,
    cx: &mut Context<Workbench>,
) -> impl Fn(&TakeSuggestion, &mut Window, &mut App) + use<> {
    let (agent, this) = (agent.to_owned(), cx.weak_entity());
    move |_: &TakeSuggestion, window: &mut Window, cx: &mut App| {
        let taken = this.update(cx, |bench, cx| {
            let composing = bench.composing_mut(&agent)?;
            let draft = composing.draft.clone();
            if !draft.read(cx).value().is_empty() {
                return None;
            }
            let suggestion = composing.suggested.take()?;
            let last_line = suggestion.matches('\n').count() as u32;
            draft.update(cx, |draft, cx| {
                draft.set_value(suggestion, window, cx);
                draft.set_cursor_position(Position::new(last_line, u32::MAX), window, cx);
            });
            bench.typed_draft(&agent, cx);
            Some(())
        });
        if !matches!(taken, Ok(Some(()))) {
            cx.propagate();
        }
    }
}

/// Hands a key's action to the menu over the draft of `agent`'s chat.
pub(super) fn offered<A: gpui::Action>(
    agent: &str,
    act: fn(&mut Workbench, &str, &mut Window, &mut Context<Workbench>),
    cx: &mut Context<Workbench>,
) -> impl Fn(&A, &mut Window, &mut App) + use<A> {
    let (agent, this) = (agent.to_owned(), cx.weak_entity());
    move |_: &A, window: &mut Window, cx: &mut App| {
        this.update(cx, |bench, cx| act(bench, &agent, window, cx))
            .ok();
    }
}

/// Stops the running turn, or the wait for a usage limit to reset, from an empty draft, so a
/// half-written message never stops the agent.
pub(super) fn stop_turn(
    agent: &str,
    cx: &mut Context<Workbench>,
) -> impl Fn(&StopTurn, &mut Window, &mut App) + use<> {
    let (agent, this) = (agent.to_owned(), cx.weak_entity());
    move |_: &StopTurn, window: &mut Window, cx: &mut App| {
        let stopped = this.update(cx, |bench, cx| {
            let chat = bench.chats.open.get(&agent)?;
            let empty = chat.composer.as_ref()?.draft.read(cx).value().is_empty();
            if !empty {
                return None;
            }
            if chat.running() || chat.resumes_at().is_some() {
                bench.stop(&agent, window, cx);
                return Some(());
            }
            let composing = bench.composing_mut(&agent)?;
            composing.dismissed = Some(composing.suggested.take()?);
            bench.redraw_composer(&agent, cx);
            Some(())
        });
        if !matches!(stopped, Ok(Some(()))) {
            cx.propagate();
        }
    }
}

/// One composer as a view of its own, mounted isolated, so a key typed in it draws only it
/// again rather than the chat or the page around it.
pub struct ComposerView {
    pub bench: WeakEntity<Workbench>,
    /// The composer it draws, as [`Workbench::composing`] names it.
    pub owner: String,
    /// The chat's agent as the stage last drew it; a composer outside a chat has none.
    pub agent: Option<AgentRow>,
}

impl gpui::Render for ComposerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (owner, agent) = (self.owner.clone(), self.agent.clone());
        self.bench
            .update(cx, |bench, cx| {
                bench.settle_composer(&owner, window, cx);
                match agent {
                    Some(agent) => {
                        let chat = bench.chats.open.get(&agent.id)?;
                        mounted_composer(bench, &agent, chat, cx)
                    }
                    None => crate::calls::reply::composer(bench, &owner, cx),
                }
            })
            .ok()
            .flatten()
            .unwrap_or_else(|| div().into_any_element())
    }
}

/// The composer with the keys it takes: the arrows through sent prompts, Escape to stop the
/// turn, and the menu's keys while it offers something.
pub(super) fn mounted_composer(
    bench: &Workbench,
    agent: &AgentRow,
    chat: &Chat,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let (composer, offering) = composer(bench, agent, chat, cx)?;
    Some(mounted(&agent.id, composer, offering, cx).into_any_element())
}

/// `owner`'s composer with the keys every composer takes: Backspace onto a chip, the arrows
/// through sent prompts, Escape to stop the turn, ⌘S to stash, and the menu's keys while it
/// offers something. Keys a composer has no use for go on to what holds it.
pub fn mounted(
    owner: &str,
    composer: Composer,
    offering: bool,
    cx: &mut Context<Workbench>,
) -> gpui_kit::Div {
    let draft = clip::Field::Composer(owner.to_owned());
    div()
        .key_context("ChatComposer")
        .capture_action(select_chip(owner, cx))
        .capture_action(clip::copies::<Copy>(draft.clone(), cx.weak_entity()))
        .capture_action(clip::copies::<Cut>(draft, cx.weak_entity()))
        .on_action(recall::<OlderPrompt>(owner, true, cx))
        .on_action(recall::<NewerPrompt>(owner, false, cx))
        .on_action(stop_turn(owner, cx))
        .on_action(take_suggestion(owner, cx))
        .on_action({
            let (owner, this) = (owner.to_owned(), cx.weak_entity());
            move |_: &StashPrompt, window: &mut Window, cx: &mut App| {
                this.update(cx, |bench, cx| bench.stash_prompt(&owner, window, cx))
                    .ok();
            }
        })
        .child(
            div()
                .when(offering, |menu| {
                    menu.key_context("ComposerMenu")
                        .on_action(offered::<Previous>(
                            owner,
                            |bench, owner, _, cx| bench.pick_choice(owner, -1, cx),
                            cx,
                        ))
                        .on_action(offered::<Next>(
                            owner,
                            |bench, owner, _, cx| bench.pick_choice(owner, 1, cx),
                            cx,
                        ))
                        .on_action(offered::<Choose>(
                            owner,
                            |bench, owner, window, cx| bench.take_choice(owner, None, window, cx),
                            cx,
                        ))
                        .on_action(offered::<Close>(
                            owner,
                            |bench, owner, _, cx| bench.dismiss_menu(owner, cx),
                            cx,
                        ))
                })
                .child(composer),
        )
}

/// Why the core turned the last message down, or that it is being / was just stashed, with Undo.
fn sent_notice(composing: &Composing, owner: &str, this: &WeakEntity<Workbench>) -> Option<Notice> {
    composing
        .refusal
        .clone()
        .map(|refusal| Notice::Refused(refusal, None))
        .or_else(|| match &composing.stash {
            StashState::Idle => None,
            StashState::Stashing => Some(Notice::Waiting(t!("Saving…").into())),
            StashState::Stashed { id, .. } => {
                let (this, owner, id) = (this.clone(), owner.to_owned(), id.clone());
                let undo: Act = Rc::new(move |window: &mut Window, cx: &mut App| {
                    this.update(cx, |bench, cx| {
                        bench.unstash_prompt(&owner, &id, window, cx)
                    })
                    .ok();
                });
                Some(Notice::Done(
                    t!("Saved for later").into(),
                    (t!("Undo").into(), undo),
                ))
            }
        })
}

/// The chat's one-line notice, which its pane draws above the dock and the box: the agent
/// being installed, else what became of the last message.
pub(super) fn notice(
    bench: &Workbench,
    agent: &str,
    cx: &mut Context<Workbench>,
) -> Option<Notice> {
    let composing = bench.composing(agent)?;
    let this = cx.weak_entity();
    installing::notice(bench, composing, &this).or_else(|| sent_notice(composing, agent, &this))
}

/// What every composer offers, whatever it sends to: the files and chips going with the
/// message, the menu over the word at the caret, the mic and the words spoken into it, and why
/// the core turned the last message down or that it was just stashed; and whether the menu is
/// open over it.
pub fn drafting(
    bench: &Workbench,
    owner: &str,
    provider: &str,
    label: String,
    (on_send, on_stop): (Act, Act),
    cx: &mut Context<Workbench>,
) -> Option<(Composer, bool)> {
    let composing = bench.composing(owner)?;
    let shown = composing
        .menu
        .as_ref()
        .filter(|menu| menu.answers(composing.draft.read(cx)));
    let dock = shown.and_then(|menu| {
        let project = bench
            .agent_by_id(owner)
            .and_then(|agent| bench.project_by_id(&agent.place, &agent.project))
            .or_else(|| bench.project());
        let repo = project
            .and_then(|project| project.code_host.as_ref())
            .map(|host| host.repo.clone());
        mention::dock(bench, owner, menu, repo.as_deref(), cx)
    });
    let offering = dock.is_some();
    let this = cx.weak_entity();
    let on_add = {
        let (this, owner) = (this.clone(), owner.to_owned());
        Rc::new(move |window: &mut Window, cx: &mut App| {
            this.update(cx, |bench, cx| bench.add_files(&owner, window, cx))
                .ok();
        })
    };
    let remove = {
        let (this, owner) = (this.clone(), owner.to_owned());
        move |index: usize, window: &mut Window, cx: &mut App| {
            this.update(cx, |bench, cx| bench.detach(&owner, index, window, cx))
                .ok();
        }
    };
    let forget = {
        let (this, owner) = (this.clone(), owner.to_owned());
        move |index: usize, _: &mut Window, cx: &mut App| {
            this.update(cx, |bench, cx| bench.forget(&owner, index, cx))
                .ok();
        }
    };
    let open = {
        let this = this.clone();
        move |path: PathBuf, window: &mut Window, cx: &mut App| {
            this.update(cx, |bench, cx| bench.show_picture(path, window, cx))
                .ok();
        }
    };
    let fresh = (composing.fresh.as_ref())
        .filter(|(_, at)| at.elapsed() < attach::FRESH)
        .map(|(path, _)| path.as_path());
    let tiles = attach::tiles(
        (&composing.attachments, fresh),
        &composing.context,
        remove,
        forget,
        open,
        Some(&bench.asks),
        cx,
    )
    .map(IntoElement::into_any_element);
    let notice = sent_notice(composing, owner, &this);
    let acts = bench.dictation_acts(owner, cx);
    let composer = Composer::new(&composing.draft, provider, label, on_send, on_stop)
        .hint(composing.hint.clone())
        .notice(notice)
        .attachments(
            tiles,
            on_add,
            Rc::new(attach::on_paste(owner, cx)),
            attach::chip(cx.weak_entity(), attach::numbers(owner, cx.weak_entity())),
        )
        .folders(bench.adds_folders(owner, cx))
        .lines(lines(owner))
        .dictation(composing.mic.clone())
        .inline_dictation(bench.voice.read(cx).inline_for(owner, acts))
        .menu(dock);
    Some((composer, offering))
}

/// How many lines tall `owner`'s draft is while it holds fewer: a chat's has room to write in,
/// and a reply is one line until it is more.
fn lines(owner: &str) -> usize {
    match About::of(owner) {
        None => 2,
        Some(_) => 1,
    }
}

/// Takes a SnapShot into `owner`'s draft.
pub fn snapshot(owner: &str, this: &WeakEntity<Workbench>) -> Act {
    let (this, owner) = (this.clone(), owner.to_owned());
    Rc::new(move |window: &mut Window, cx: &mut App| {
        crate::keymap::counted(crate::snapshot::COMMAND, cx);
        this.update(cx, |bench, cx| {
            bench.snapshot(Some(owner.clone()), false, window, cx)
        })
        .ok();
    })
}

/// What was saved for later, over `owner`'s draft while `&` is typed in it, and whether it is.
pub fn with_saved(
    bench: &Workbench,
    owner: &str,
    composer: Composer,
    cx: &mut Context<Workbench>,
) -> (Composer, bool) {
    let tray = bench.composing(owner).and_then(|composing| {
        let menu = (composing.menu.as_ref()).filter(|menu| menu.answers(composing.draft.read(cx)));
        menu.and_then(|menu| menu.tray())
    });
    let tray = tray.map(|tray| crate::stash::tray(bench, owner, &tray, cx));
    let open = tray.is_some();
    (composer.tray(tray), open)
}

/// Why `agent`'s models could not be read, in the person's words, with the account to sign in
/// to when this host can.
fn models_unread(
    bench: &Workbench,
    agent: &AgentRow,
    saved: &WorkspaceAgent,
    failure: &ChatFailure,
    retry: crate::chat::model_picker::Retry,
) -> crate::chat::model_picker::Unread {
    let name = bench.agent_name(&agent.provider);
    let host = match &agent.place {
        crate::hosts::Place::Account(key) => Some(bench.host_name(key)),
        crate::hosts::Place::This => None,
    };
    let said = match (failure.kind, host) {
        (FailureKind::SignIn, Some(host)) => {
            t!(
                "{agent} isn't signed in on {host}",
                agent = name,
                host = host
            )
        }
        (FailureKind::SignIn, None) => t!("{agent} isn't signed in", agent = name),
        (_, _) => match &failure.details {
            Some(details) => t!(
                "Couldn't ask {agent} for its models: {details}",
                agent = name,
                details = details
            ),
            None => t!("Couldn't ask {agent} for its models", agent = name),
        },
    };
    let account = (failure.account.as_deref())
        .or(saved.profile_id.as_deref())
        .and_then(|id| bench.accounts.profile_on(&agent.place, id))
        .or_else(|| bench.accounts.current_on(&agent.place, &agent.provider))
        .map(|profile| profile.id.clone());
    let sign_in = match (failure.kind == FailureKind::SignIn, &agent.place) {
        (true, crate::hosts::Place::This) => account,
        (true, crate::hosts::Place::Account(_)) => {
            account.or_else(|| Some(crate::accounts::harness_signing_id(&agent.provider)))
        }
        (false, _) => None,
    };
    crate::chat::model_picker::Unread {
        said: said.into(),
        sign_in,
        retry: (failure.kind != FailureKind::SignIn).then_some(retry),
    }
}

pub(super) fn composer(
    bench: &Workbench,
    agent: &AgentRow,
    chat: &Chat,
    cx: &mut Context<Workbench>,
) -> Option<(Composer, bool)> {
    let composing = chat.composer.as_ref()?;
    let head = chat.state.as_ref();
    let kind = bench.reads.catalog.kind(&agent.provider);
    let label = bench.agent_name(&agent.provider).to_owned();
    let reads_models = matches!(
        kind.and_then(|kind| kind.chat),
        Some(ChatDriver::Claude | ChatDriver::Codex | ChatDriver::Pi | ChatDriver::Opencode)
    );
    let this = cx.weak_entity();
    let on_send: Act = {
        let (this, agent) = (this.clone(), agent.id.clone());
        Rc::new(move |window: &mut Window, cx: &mut App| {
            this.update(cx, |bench, cx| bench.send(&agent, false, window, cx))
                .ok();
        })
    };
    let on_stop: Act = {
        let (this, agent) = (this.clone(), agent.id.clone());
        Rc::new(move |window: &mut Window, cx: &mut App| {
            this.update(cx, |bench, cx| bench.stop(&agent, window, cx))
                .ok();
        })
    };
    let (composer, offering) = drafting(
        bench,
        &agent.id,
        &agent.provider,
        label,
        (on_send, on_stop),
        cx,
    )?;
    let call_active = bench.is_agent_live_call(&agent.id, agent.chief, cx);
    let on_live_call: Act = {
        let (this, agent_id, agent_name, project) = (
            this.clone(),
            agent.id.clone(),
            if agent.chief {
                "Chief".to_owned()
            } else {
                agent
                    .handle()
                    .map(str::to_owned)
                    .unwrap_or_else(|| agent.title.clone())
            },
            (!agent.project.is_empty()).then(|| agent.project.clone()),
        );
        Rc::new(move |window: &mut Window, cx: &mut App| {
            this.update(cx, |bench, cx| {
                if bench.live_call.read(cx).is_active() {
                    bench.toggle_live_call(window, cx);
                } else {
                    bench.start_live_call(
                        Some(agent_id.clone()),
                        agent_name.clone(),
                        project.clone(),
                        window,
                        cx,
                    );
                }
            })
            .ok();
        })
    };
    let composer = composer
        .when(cfg!(target_os = "macos"), |composer| {
            composer.snapshot(snapshot(&agent.id, &this))
        })
        .live_call(call_active, on_live_call)
        .suggested(composing.suggested.is_some());
    let (mut composer, tray_open) = with_saved(bench, &agent.id, composer, cx);
    let saved = bench.view_at(&agent.place).and_then(|view| {
        view.workspace
            .agents
            .iter()
            .find(|saved| saved.id == agent.id)
    });
    let fresh = chat.is_new(cx)
        && saved.is_some_and(|saved| saved.resume_id.is_none() && saved.worktree.is_none());
    let strip = saved.map(|saved| strip(bench, agent, saved, fresh, head, cx));
    composer = composer.notice(None);
    composer = composer
        .text_scale(chat.scale)
        .strip(strip)
        .ready(settable(agent, head, fresh))
        .running(chat.works())
        .steers(bench.steers_mid_turn())
        .usage(
            head.and_then(|head| head.usage.clone()),
            head.and_then(|head| head.compactions.clone()),
        )
        .expired(
            head.and_then(|head| head.expired_cache.clone())
                .map(|expired| {
                    let (this, agent) = (this.clone(), agent.id.clone());
                    let summarise: crate::chat::composer::Summarise =
                        Rc::new(move |on: bool, _: &mut Window, cx: &mut App| {
                            this.update(cx, |bench, _| bench.summarise_first(&agent, on))
                                .ok();
                        });
                    (expired, summarise)
                }),
        );
    let pick: crate::chat::model_picker::Set = {
        let (this, agent) = (this.clone(), agent.id.clone());
        Rc::new(
            move |config: &str, value: &str, _: &mut Window, cx: &mut App| {
                let ask = ChatAsk::Config {
                    agent: agent.clone(),
                    config: config.to_owned(),
                    value: value.to_owned(),
                };
                this.update(cx, |bench, _| bench.ask_chat(ask)).ok();
            },
        )
    };
    let started = head.is_some_and(|head| head.connection == ChatConnection::Ready);
    let head_model = head.and_then(|head| head.model.clone());
    let head_effort = head.and_then(|head| head.effort.clone());
    let head_needs_models = head_model
        .as_ref()
        .is_none_or(|picker| picker.choices.is_empty() || is_synthetic_single_model(picker));
    let target = bench.chat_target(&agent.id);
    let launchers = bench.launchers_at(target.place());
    let (model, effort) = resolve_pickers(PickerInputs {
        provider: &agent.provider,
        profile: saved.and_then(|saved| saved.profile_id.as_deref()),
        model_provider: saved.and_then(|saved| saved.model_provider.as_deref()),
        started,
        reads_models,
        head_model,
        head_effort,
        saved_model: saved.and_then(|saved| saved.model.as_deref()),
        saved_effort: saved.and_then(|saved| saved.effort.as_deref()),
        launchers,
    });
    if let Some(saved) = saved {
        let moving: crate::chat::model_picker::Move = {
            let (this, agent) = (this.clone(), agent.id.clone());
            Rc::new(move |to: crate::chat::model_picker::Moving, _, cx| {
                this.update(cx, |bench, cx| match fresh {
                    true => bench.move_chat(&agent, to),
                    false => bench.hand_off(&agent, to, false, cx),
                })
                .ok();
            })
        };
        let reading = reads_models
            || head.is_some_and(|head| {
                matches!(
                    head.connection,
                    ChatConnection::Starting | ChatConnection::Initializing
                )
            })
            || matches!(kind.and_then(|kind| kind.chat), Some(ChatDriver::Acp));
        let picked = crate::chat::model_picker::Picked {
            provider: agent.provider.clone(),
            profile: saved.profile_id.clone(),
            model: model.clone(),
            effort: effort.clone(),
            speed: head.and_then(|head| head.speed.clone()).filter(|_| started),
            model_provider: saved.model_provider.clone(),
            project: saved.project.clone(),
            locked: !fresh,
            idle: idle(head),
            pending: match (started, reading) {
                (true, _) => None,
                (false, true) => Some(t!("Reading the models…")),
                (false, false) => Some(t!("Models show once the agent starts")),
            },
            unread: head
                .and_then(|head| head.models_unread.as_ref())
                .filter(|_| !started)
                .map(|failure| {
                    let (this, id) = (this.clone(), agent.id.clone());
                    let retry = Rc::new(move |_: &mut Window, cx: &mut App| {
                        this.update(cx, |bench, cx| {
                            bench.read_models(&id);
                            bench.redraw_composer(&id, cx);
                        })
                        .ok();
                    });
                    models_unread(bench, agent, saved, failure, retry)
                }),
            set: pick.clone(),
            moving,
            account: matches!(target.place(), crate::hosts::Place::This)
                .then(|| account_pick(cx.entity(), agent.id.clone(), !fresh)),
            target,
        };
        let open = chat
            .composer
            .as_ref()
            .is_some_and(|composing| composing.model_open);
        let opened: crate::chat::composer::Opened = {
            let (this, agent) = (this.clone(), agent.id.clone());
            Rc::new(move |open: bool, cx: &mut App| {
                this.update(cx, |bench, cx| {
                    if open && (!started || head_needs_models) {
                        bench.read_models(&agent);
                    }
                    if let Some(composing) = bench.composing_mut(&agent) {
                        composing.model_open = open;
                        bench.redraw_composer(&agent, cx);
                    }
                })
                .ok();
            })
        };
        composer = composer
            .model_menu(picked, cx.entity())
            .model_open(open, opened);
    }
    if model.is_some() || effort.is_some() {
        composer = composer.pickers(model, effort, pick.clone());
    }
    let mode = bench
        .effective_permission_mode(&agent.id)
        .filter(|_| kind.is_some_and(|kind| kind.bypass));
    if let Some(mode) = mode {
        let held = head.is_some_and(|head| !head.permissions.is_empty());
        let agent = agent.id.clone();
        let offered = [
            Some(PermissionMode::WorkspaceWrite),
            kind.is_some_and(|kind| kind.auto)
                .then_some(PermissionMode::Auto),
            Some(PermissionMode::Bypass),
        ];
        composer = composer.modes(super::composer::Modes {
            current: mode,
            offered: offered.into_iter().flatten().collect(),
            held,
            pick: Rc::new(move |chosen, _, cx| {
                this.update(cx, |bench, cx| bench.switch_mode(&agent, chosen, cx))
                    .ok();
            }),
            work: head
                .and_then(|head| head.session_mode.clone())
                .map(|picker| (picker, pick.clone())),
        });
    }
    Some((composer, offering || tray_open))
}

/// Whether no agent is running the chat: it rests until the person writes, is connecting, or ended.
fn idle(head: Option<&ChatHead>) -> bool {
    head.is_none_or(|head| {
        !head.running
            && matches!(
                head.connection,
                ChatConnection::Connecting
                    | ChatConnection::Starting
                    | ChatConnection::Initializing
                    | ChatConnection::Stopped
                    | ChatConnection::Error
            )
    })
}

/// Whether the chat takes a new account, mode or model now: its agent is up, or the chat is
/// `fresh` and its agent not up yet, which takes what is picked as it starts.
fn settable(agent: &AgentRow, head: Option<&ChatHead>, fresh: bool) -> bool {
    let unstarted = agent.status == AgentStatus::Starting
        && head.is_none_or(|head| head.connection == ChatConnection::Connecting);
    unstarted
        || head.is_some_and(|head| match head.connection {
            ChatConnection::Ready => true,
            ChatConnection::Starting | ChatConnection::Initializing => fresh,
            _ => false,
        })
}

/// Where the chat runs, for the strip docked on its composer: its project, which names a
/// worktree agent's project rather than its worktree's folder, the branch or worktree it works
/// on, and the account it runs on.
/// Moves the chat onto the account picked: a started chat hands over, a fresh one starts again.
fn account_pick(
    this: Entity<Workbench>,
    agent: String,
    started: bool,
) -> crate::account_picker::Pick {
    Rc::new(move |chosen, cx| {
        this.update(cx, |bench, cx| match started {
            true => crate::accounts::move_chat(bench, &agent, chosen, cx),
            false => bench.start_as(
                &agent,
                AgentPatch {
                    profile_id: Some(Some(chosen.id.clone())),
                    ..AgentPatch::default()
                },
                &chosen.name,
            ),
        })
    })
}

pub(super) fn strip(
    bench: &Workbench,
    agent: &AgentRow,
    saved: &WorkspaceAgent,
    fresh: bool,
    head: Option<&ChatHead>,
    cx: &mut Context<Workbench>,
) -> Strip {
    let project = bench
        .projects()
        .iter()
        .find(|project| project.id == saved.project);
    let folder = project.map_or(saved.cwd.as_path(), |project| project.path.as_path());
    let switch = bench.worktree_switch(&agent.id, cx);
    let path: SharedString = {
        let home = bench.home_at(bench.chat_target(&agent.id).place());
        crate::ui::path::tilde(&folder.to_string_lossy(), home.as_deref()).into()
    };
    let branch = match &switch {
        Some((switch @ Switch::In { branch, .. }, _)) => {
            Some((branch.clone().into(), switch.about().into()))
        }
        None | Some((Switch::Choosing { .. }, _)) => {
            project.and_then(|project| project.git.as_ref()).map(|git| {
                let about = format!("{}\n{path}", git.branch);
                (git.branch.clone().into(), about.into())
            })
        }
        Some((Switch::Always | Switch::Preparing { .. }, _)) => None,
    };
    let worktree = switch
        .filter(|(switch, _)| !matches!(switch, Switch::In { .. }))
        .map(|(switch, flip)| {
            crate::worktrees::switch::toggle(format!("worktree-{}", agent.id), &switch, flip, cx)
        });
    let moving_to = (bench.chats.open.get(&agent.id))
        .and_then(|chat| chat.switching.as_ref())
        .map(|switching| switching.to.clone());
    let moving = moving_to.is_some();
    let on = moving_to.or_else(|| saved.profile_id.clone()).or_else(|| {
        bench
            .accounts
            .current(&agent.provider)
            .map(|profile| profile.id.clone())
    });
    let place = bench.chat_target(&agent.id).place().clone();
    let host = match &place {
        crate::hosts::Place::Account(host) => Some(bench.host_name(host)),
        crate::hosts::Place::This => None,
    };
    // The accounts listed are this host's, and moving a chat to one is this host's to do.
    let here = host.is_none();
    let account = on.filter(|_| here).and_then(|on| {
        let started = !fresh;
        let pick = account_pick(cx.entity(), agent.id.clone(), started);
        let chat = crate::account_picker::Chat {
            key: &agent.id,
            provider: &agent.provider,
            on: &on,
            started: started.then_some(agent.id.as_str()),
            model: saved.model.as_deref(),
            moving,
            pick,
        };
        let running = head.is_some_and(|head| head.running);
        crate::account_picker::picker(bench, chat, running, !settable(agent, head, fresh), cx)
    });
    let any_other = (bench.host_choices().iter())
        .any(|option| matches!(option.choice, crate::hosts::HostChoice::Account(_)));
    let sync = bench.rails.chat_syncs.get(&agent.id).map(|sync| {
        let (chat, this) = (agent.id.clone(), cx.weak_entity());
        super::composer::HostSync {
            host: sync.host.clone(),
            host_kind: bench.host_kind_by_key(&sync.key),
            ready: sync.ready,
            cancel: Rc::new(move |_, cx| {
                let _ = this.update(cx, |bench, cx| bench.end_chat_sync(&chat, cx));
            }),
        }
    });
    let syncing = sync.is_some();
    let pickable = fresh && !syncing;
    let hosts = (pickable && any_other && saved.worktree.is_none() && !saved.terminal).then(|| {
        let here = crate::copies::HostCopy {
            place: place.clone(),
            project: saved.project.clone(),
            host: host.clone().unwrap_or_else(|| t!("This host").into()),
            path: folder.to_path_buf(),
            git: project.and_then(|project| project.git.clone()),
            away: false,
        };
        let (agent, this) = (agent.id.clone(), cx.entity());
        Box::new(move |trigger: gpui_kit::base::Button| {
            crate::pickers::host_picker::around(trigger, &agent, here, &this)
        }) as super::composer::ChipMenu
    });
    Strip {
        picked: (head.and_then(|head| head.placed.as_ref()))
            .filter(|_| fresh)
            .and_then(|placed| placed.placed.clone().map(SharedString::from)),
        offline: project
            .filter(|_| fresh && host.is_none())
            .and_then(|project| crate::servers::offline_for(bench, project))
            .map(|server| {
                t!(
                    "{name} is offline. This chat runs on this host and syncs when the VPN is back.",
                    name = server.server_name
                )
                .into()
            }),
        fresh,
        names_host: any_other || host.is_some(),
        host,
        host_kind: bench.host_kind_at(&place),
        hosts,
        project: fresh.then(|| {
            match project.filter(|project| project.space_home || project.kept_by_sikemux()) {
                // A folder Sikemux made has no name worth reading, so it goes by its project's.
                Some(made) => made.name.clone().into(),
                None => folder
                    .file_name()
                    .map_or_else(|| folder.to_string_lossy(), |name| name.to_string_lossy())
                    .into_owned()
                    .into(),
            }
        }),
        path,
        branch,
        sync,
        moves: pickable.then(|| {
            let (agent, cwd, this) = (
                agent.id.clone(),
                saved.cwd.to_string_lossy().into_owned(),
                cx.entity(),
            );
            let place = bench.chat_target(&agent).place().clone();
            Box::new(move |trigger: gpui_kit::base::Button| {
                let place = place.clone();
                crate::pickers::project_switcher::around(trigger, &agent, &cwd, place, &this)
            }) as super::composer::ChipMenu
        }),
        // A chat on its way to another host starts no worktree here.
        worktree: worktree.filter(|_| !syncing),
        pull: crate::worktrees::head::pull_badge(bench, &agent.id, cx),
        team: super::team_thread::pill(bench, agent, cx),
        listening: {
            let own = head.map_or(&[][..], |head| head.triggers.as_slice());
            let local_project = project
                .filter(|_| place == bench.place())
                .map(|project| (project.id.as_str(), project.path.to_string_lossy()));
            let project_ref = local_project
                .as_ref()
                .map(|(id, folder)| (*id, folder.as_ref()));
            super::listening::item(bench, agent, own, project_ref, cx)
        },
        account,
    }
}

/// One step through `prompts`, oldest first, as a shell's arrows: up from an empty draft, and
/// either way while the draft still shows a prompt they brought back, which `recalled` keeps with
/// what was typed. Stepping past the latest gives back what was typed. None leaves the arrow to
/// the draft's text.
pub fn step_prompts(
    prompts: &[String],
    recalled: &mut Option<(usize, String)>,
    older: bool,
    draft: &str,
) -> Option<String> {
    let showing = recalled
        .as_ref()
        .is_some_and(|(at, _)| prompts.get(*at).map(String::as_str) == Some(draft));
    if !showing {
        *recalled = None;
        if !older || !draft.trim().is_empty() {
            return None;
        }
    }
    let (at, typed) = recalled.take().unwrap_or((prompts.len(), draft.to_owned()));
    if older {
        let at = at.checked_sub(1)?;
        *recalled = Some((at, typed));
        return prompts.get(at).cloned();
    }
    match prompts.get(at + 1) {
        Some(prompt) => {
            *recalled = Some((at + 1, typed));
            Some(prompt.clone())
        }
        None => Some(typed),
    }
}

impl Chat {
    /// The choice the arrows are on: where they moved to, else the one picked, else the first.
    pub(super) fn cursor_at(&self, question: &Question) -> usize {
        match (
            &self.cursor,
            self.picks.get(&question.id).map(|pick| &pick.answer),
        ) {
            (Some((id, at)), _) if *id == question.id => *at,
            (_, Some(Answer::Choice(choice))) => *choice,
            _ => 0,
        }
    }

    /// What the person sent in this chat, oldest first, then what waits behind the turn, with
    /// a prompt sent again back to back kept once.
    pub(super) fn prompts(&self, cx: &App) -> Vec<String> {
        let rows = self.transcript.read(cx).rows();
        let sent = rows
            .iter()
            .map(|row| &row.message)
            .filter(|message| message.role == ChatRole::User && message.letters.is_empty());
        let texts = sent.map(|message| {
            message
                .parts
                .iter()
                .filter_map(text_of)
                .map(|(text, _)| text)
                .collect::<String>()
        });
        let queued = self
            .state
            .iter()
            .flat_map(|head| head.queued.iter().map(|queued| queued.text.clone()));
        let mut prompts: Vec<String> = Vec::new();
        for text in texts.chain(queued) {
            let text = text.trim();
            if !text.is_empty() && prompts.last().map(String::as_str) != Some(text) {
                prompts.push(text.to_owned());
            }
        }
        prompts
    }

    /// One step through the prompts sent in this chat.
    pub fn recall(&mut self, older: bool, draft: &str, cx: &App) -> Option<String> {
        step_prompts(&self.prompts(cx), &mut self.recalled, older, draft)
    }

    /// What the empty draft says, as the chat stands: what typing answers, or where words go.
    /// `steer_first` is the person's choice that sending mid-turn steers rather than queues;
    /// `to` is who the words go to, said in place of asking about the project, and whether the
    /// chat's commands are offered beside it.
    pub fn hint<'a>(
        &self,
        agent: &str,
        questions: impl Iterator<Item = &'a Question>,
        steer_first: bool,
        to: Option<(&str, bool)>,
    ) -> String {
        let open: Vec<&Question> = questions.filter(|question| question.asks(agent)).collect();
        if let Some(current) = self.current(&open).filter(|_| !self.is_folded(&open)) {
            let ix = open
                .iter()
                .position(|question| question.id == current.id)
                .unwrap_or(0);
            return t!(
                "Or answer “{question}” in your own words",
                question = current.title(ix, open.len())
            );
        }
        let ask = || match to {
            Some((to, true)) => t!("{to}, / for commands, $ for skills", to = to),
            Some((to, false)) => to.to_owned(),
            None => t!("Ask about this project, / for commands, $ for skills").to_owned(),
        };
        let Some(head) = &self.state else {
            return ask();
        };
        match head.connection {
            ChatConnection::Error | ChatConnection::Stopped => {
                t!("Reconnect to continue this conversation").into()
            }
            ChatConnection::Ready if head.running && steer_first && self.steers() => {
                t!("Send to steer this turn").into()
            }
            ChatConnection::Ready if head.running => {
                t!("Send to queue behind the running turn").into()
            }
            _ => ask(),
        }
    }

    /// What the agent predicts the person sends next, while nothing else waits on them: the
    /// session ready, no turn running, and no permission or question open.
    pub fn suggestion<'a>(
        &self,
        agent: &str,
        mut questions: impl Iterator<Item = &'a Question>,
    ) -> Option<&str> {
        let head = self.state.as_ref()?;
        let free = head.connection == ChatConnection::Ready
            && !head.running
            && head.permissions.is_empty()
            && !questions.any(|question| question.asks(agent));
        head.suggestion.as_deref().filter(|_| free)
    }

    /// The command `text` starts with when this session lists commands and not that one. Only a
    /// first word like `/name` counts, so a path such as `/usr/bin` goes to the agent as text.
    pub fn unknown_command<'a>(&self, text: &'a str) -> Option<&'a str> {
        let commands = &self.state.as_ref()?.commands;
        let word = text.strip_prefix('/')?;
        let name = word.split(char::is_whitespace).next().unwrap_or(word);
        let named = !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ':' | '.'));
        (named && !commands.is_empty() && !commands.iter().any(|command| command.name == name))
            .then_some(name)
    }

    /// What the composer's text asks of the core: the answer to the question it answers, or
    /// words for the agent, which steer a running turn unless queued behind it.
    pub fn sent(
        &mut self,
        agent: &str,
        text: String,
        (paths, mut context): (Vec<String>, Vec<ChatContext>),
        queue: bool,
        open: &[&Question],
    ) -> Option<Answering> {
        if let Some(composing) = self.composer.as_mut() {
            composing.clear_refusal();
            composing.attachments.clear();
            composing.context.clear();
            composing.tracked_context.clear();
        }
        self.recalled = None;
        let answering = self.current(open).filter(|_| !self.is_folded(open));
        if let Some(id) = answering.map(|question| question.id.clone()) {
            let shown = match text.is_empty() {
                true => paths.join(", "),
                false => text.clone(),
            };
            return self
                .pick(
                    &id,
                    Pick {
                        answer: Answer::Text {
                            text,
                            paths,
                            context,
                        },
                        shown,
                    },
                    open,
                )
                .map(Answering::Answers);
        }
        context.extend(self.reply_context());
        if self.steers() && !queue {
            let message = QueuedMessage {
                text,
                paths,
                context,
            };
            return Some(Answering::Ask(self.steer_queued(agent, Some(message))));
        }
        self.awaits_agent = !self.ready();
        Some(Answering::Ask(Ask::Chat(ChatAsk::Prompt {
            agent: agent.to_owned(),
            text,
            paths,
            context,
            attach: self.mark.is_none(),
        })))
    }

    /// A turn is running that takes words mid-turn.
    pub(crate) fn steers(&self) -> bool {
        self.state
            .as_ref()
            .is_some_and(|head| head.running && head.capabilities.steering)
    }

    /// With ⌘ and nothing written, the messages waiting behind the turn go into it now.
    pub fn steer_waiting(&self, agent: &str) -> Option<Ask> {
        let waiting = self
            .state
            .as_ref()
            .is_some_and(|head| !head.queued.is_empty());
        (self.steers() && waiting).then(|| self.steer_queued(agent, None))
    }

    /// Puts the messages waiting behind the running turn into it, and `message` after them.
    pub(super) fn steer_queued(&self, agent: &str, message: Option<QueuedMessage>) -> Ask {
        let ids = self.state.as_ref().map_or(Vec::new(), |head| {
            head.queued.iter().map(|queued| queued.id.clone()).collect()
        });
        Ask::Chat(ChatAsk::Steer {
            agent: agent.to_owned(),
            ids,
            message,
            attach: self.mark.is_none(),
        })
    }
}

impl Workbench {
    /// Makes the composers of the chats the tab in front shows, which needs the window.
    pub(crate) fn compose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for agent in self.ids_on_stage() {
            self.compose_chat(&agent, window, cx);
        }
    }

    fn compose_chat(&mut self, agent: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !(self.chats.open.get(agent)).is_some_and(|chat| chat.composer.is_none()) {
            return;
        }
        let mut composing = self.new_composing(agent, window, cx);
        let Some(chat) = self.chats.open.get_mut(agent) else {
            return;
        };
        let drafts = match crate::chat::draft::is_elsewhere(chat) {
            true => self.feeds.front_mut().and_then(|feed| feed.drafts.as_ref()),
            false => self.feeds.this.drafts.as_ref(),
        };
        if let Some(drafts) = drafts {
            composing.start_from(drafts, agent, window, cx);
        }
        chat.composer = Some(composing);
        self.watch_drafts();
        if let Some(text) = self.chats.deliveries.remove(agent) {
            self.deliver(agent, text, window, cx);
        }
        if let Some((paths, notes)) = self.chats.held_files.remove(agent) {
            self.attach_there(agent, paths, notes, window, cx);
        }
    }

    /// A composer named `owner`, sending what it holds on Return and keeping it as the person
    /// types.
    pub(crate) fn new_composing(
        &mut self,
        owner: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Composing {
        let draft = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(lines(owner), 12)
                .submit_on_enter(true)
        });
        let sending = {
            let owner = owner.to_owned();
            let was_empty = Cell::new(true);
            cx.subscribe_in(
                &draft,
                window,
                move |bench, draft, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter {
                        shift: false,
                        secondary,
                    } => bench.send(&owner, *secondary, window, cx),
                    InputEvent::Change => {
                        let empty = draft.read(cx).value().is_empty();
                        if was_empty.replace(empty) != empty {
                            if !empty {
                                bench.began_writing(&owner);
                            }
                            bench.redraw_composer(&owner, cx);
                            if bench
                                .feeds
                                .questions_outside_calls()
                                .any(|question| question.asks(&owner))
                            {
                                bench.parts.redraw(&bench.parts.stage, cx);
                            }
                        }
                        if let Some(composing) = bench.composing_mut(&owner) {
                            composing.settle(cx);
                        }
                        bench.offer(&owner, cx);
                        bench.typed_draft(&owner, cx);
                    }
                    InputEvent::Focus => {
                        if let Some(composing) = bench.composing_mut(&owner) {
                            composing.focused = true;
                        }
                        crate::keyboard::reclaim_native_keyboard(window);
                    }
                    InputEvent::Blur => {
                        if let Some(composing) = bench.composing_mut(&owner) {
                            composing.focused = false;
                        }
                    }
                    _ => {}
                },
            )
        };
        let mic = {
            let (voice, toggle) = (
                self.voice.clone(),
                crate::chat::dictate(owner, cx.weak_entity()),
            );
            let slim = About::of(owner).is_some();
            cx.new(|cx| crate::voice::MicButton::new(voice, toggle, slim, cx))
        };
        let bench = cx.weak_entity();
        let agent = self.agent_by_id(owner);
        let view = cx.new(|_| crate::chat::ComposerView {
            bench,
            owner: owner.to_owned(),
            agent,
        });
        Composing {
            draft,
            view,
            mic,
            hint: SharedString::default(),
            on_work: false,
            settles: None,
            suggested: None,
            dismissed: None,
            attachments: super::pills::Files::default(),
            kept_from: HashMap::new(),
            fresh: None,
            menu: None,
            model_open: false,
            focused: false,
            context: Vec::new(),
            tracked: None,
            tracked_context: HashMap::new(),
            refusal: None,
            refusal_transient: false,
            stash: StashState::Idle,
            stage: ComposeStage::Writing,
            synced: Default::default(),
            read_rev: 0,
            arrived: None,
            saving: Default::default(),
            _keeping: Task::ready(()),
            _heard: [sending],
        }
    }

    /// Hands `agent` text from elsewhere in the app, such as a terminal's selection, and brings
    /// its tab to the front: typed into its CLI when it runs in a terminal, else at the end of
    /// its chat's draft after a blank line, with the draft focused.
    pub fn deliver(
        &mut self,
        agent: &str,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self.chat_target(agent);
        if let Some(kept) = self.kept_agent_at(target.place(), agent) {
            let at = At::project(&kept.project);
            target.call_typed::<call::OpenTab>(OpenTab::new(at, PaneKind::Agent, agent));
        }
        if let Some((place, session)) = self.agent_terminal(agent) {
            let key = self.terminals.key(&place, session);
            crate::terminal::hand_to(self, key, text, cx);
            if let Some(focus) = self.terminals.focus(key) {
                window.focus(focus, cx);
                crate::keyboard::reclaim_native_keyboard(window);
            }
            return;
        }
        let Some(draft) = self
            .chats
            .open
            .get(agent)
            .and_then(|chat| Some(chat.composer.as_ref()?.draft.clone()))
        else {
            self.chats
                .deliveries
                .entry(agent.to_owned())
                .and_modify(|held| *held = format!("{held}\n\n{text}"))
                .or_insert(text);
            return;
        };
        append(&draft, &text, window, cx);
        draft.read(cx).focus_handle(cx).focus(window, cx);
        self.redraw_composer(agent, cx);
    }

    /// Stops the turn running in `agent`'s chat. The messages waiting behind it come back
    /// to the draft rather than going out after it.
    pub fn stop(&mut self, agent: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat) = self.chats.open.get(agent) else {
            return;
        };
        let waiting = chat.waiting().join("\n\n");
        if let Some(composing) = chat.composer.as_ref().filter(|_| !waiting.is_empty()) {
            append(&composing.draft, &waiting, window, cx);
        }
        self.ask_chat(ChatAsk::Cancel {
            agent: agent.to_owned(),
        });
        self.redraw_composer(agent, cx);
        self.parts.redraw(&self.parts.stage, cx);
    }

    /// Applies any returned or arrived draft waiting on `owner`'s composer.
    pub(crate) fn settle_composer(
        &mut self,
        owner: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut returned = false;
        if let Some(composing) = self.composing_mut(owner) {
            let empty = composing.is_empty(cx) && composing.context.is_empty();
            let returned_held = match std::mem::take(&mut composing.stage) {
                ComposeStage::Returned(held) => Some(held),
                stage => {
                    composing.stage = stage;
                    None
                }
            };
            if let Some(held) = returned_held.filter(|_| empty) {
                composing.put(held, window, cx);
                returned = true;
            }
            composing.take_arrived(window, cx);
        }
        if returned {
            self.keep_draft(owner, cx);
        }
    }

    /// Keeps what the empty drafts of the chats shown say in step with how each chat stands, and
    /// the keys in the one in front.
    pub(crate) fn hint(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let front = self.agent().map(|agent| agent.id);
        if front.is_none() {
            self.chats.front = None;
        }
        for row in self.agents_on_stage() {
            let in_front = front.as_deref() == Some(row.id.as_str());
            self.hint_chat(row, in_front, window, cx);
        }
    }

    fn hint_chat(
        &mut self,
        row: AgentRow,
        in_front: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let agent = row.id.clone();
        self.send_after_worktree(&agent, window, cx);
        self.settle_composer(&agent, window, cx);
        if !self.chats.open.contains_key(&agent) {
            return;
        }
        if in_front {
            self.focus_draft(&agent, window, cx);
        }
        let steer_first = self.steers_mid_turn();
        let chief_hears = (self.chats.open.get(&agent))
            .and_then(|chat| chat.state.as_ref())
            .is_some_and(|head| head.chief_hears.is_some());
        let narrowed = (self.chats.open.get(&agent)).and_then(Chat::narrowed_to);
        let to = match (narrowed, row.chief) {
            (Some(ask), _) => Some((t!("Reply on #{ask}", ask = ask).to_owned(), true)),
            (None, true) => Some((t!("Tell @Chief what you want").to_owned(), true)),
            (None, false) => chief_hears
                .then_some(row.name)
                .flatten()
                .map(|name| (t!("Send to @{name} · @Chief is told", name = name), false)),
        };
        let waiting = (self.chats.open.get(&agent))
            .and_then(|chat| self.waiting_call(chat.target.place(), &agent, cx));
        let call_waits = waiting.is_some();
        let Some(chat) = self.chats.open.get_mut(&agent) else {
            return;
        };
        let suggested = (!call_waits)
            .then(|| chat.suggestion(&agent, self.feeds.questions_outside_calls()))
            .flatten()
            .map(SharedString::new);
        let hint = SharedString::from(chat.hint(
            &agent,
            self.feeds.questions_outside_calls(),
            steer_first,
            to.as_ref().map(|(to, commands)| (to.as_str(), *commands)),
        ));
        let Some(composing) = chat.composer.as_mut() else {
            return;
        };
        let suggested = suggested.filter(|suggested| {
            composing.attachments.is_empty()
                && composing.context.is_empty()
                && composing.dismissed.as_ref() != Some(suggested)
        });
        let hint = suggested.clone().unwrap_or(hint);
        composing.suggested = suggested;
        composing.say(hint, cx);
    }

    fn chat_may_take_focus(&self, agent: &str, cx: &App) -> bool {
        if self.stage_covered(cx)
            || self.popover_focus(cx).is_some()
            || self.overlays.take_keys()
            || self.front_asks().is_some()
            || self.waits_for_keys()
        {
            return false;
        }
        self.focused_view()
            .and_then(|id| crate::panes::view_in(&self.tab()?.pane, &id))
            .is_none_or(|pane| match pane {
                sikemux_view::layout::Pane::View { kind, target, .. } => {
                    *kind == sikemux_view::layout::PaneKind::Agent && target == agent
                }
                sikemux_view::layout::Pane::Split { .. } => true,
            })
    }

    /// Puts the keys in the draft of the chat in front when it comes to the front, and again
    /// once its session is ready unless the person is typing somewhere other than a draft or
    /// the window itself.
    pub(crate) fn focus_draft(&mut self, agent: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.chat_may_take_focus(agent, cx) {
            return;
        }
        let Some(chat) = self.chats.open.get(agent) else {
            return;
        };
        let Some(draft) = chat
            .composer
            .as_ref()
            .map(|composing| composing.draft.clone())
        else {
            return;
        };
        let shown = (agent.to_owned(), chat.ready());
        let came_forward = self.chats.front.as_deref() != Some(agent);
        self.chats.front = Some(agent.to_owned());
        if !came_forward && self.chats.focused.as_ref() == Some(&shown) {
            return;
        }
        self.chats.focused = Some(shown);
        let held = window.focused(cx);
        let free = came_forward
            || held.as_ref().is_none_or(|held| {
                *held == self.keys.focus
                    || self.chats.open.values().any(|chat| {
                        chat.composer.as_ref().is_some_and(|composing| {
                            composing.draft.read(cx).focus_handle(cx) == *held
                        })
                    })
            });
        if free {
            let agent = agent.to_owned();
            cx.defer_in(window, move |bench, window, cx| {
                if bench.chat_may_take_focus(&agent, cx) {
                    draft.update(cx, |draft, cx| draft.focus(window, cx));
                }
            });
        }
    }

    pub(crate) fn steers_mid_turn(&self) -> bool {
        self.preferences().mid_turn_send == MidTurnSend::Steer
    }

    pub(crate) fn sends_as_steer(&self, primary: bool) -> bool {
        primary != self.steers_mid_turn()
    }

    /// Sends what the person wrote: the answer to a question it answers, else words for
    /// the agent, which join a running turn or wait behind it as the person prefers,
    /// and ⌘ does the other. ⌘ with nothing written sends the questions' answers, else
    /// steers in the messages waiting.
    pub fn send(
        &mut self,
        agent: &str,
        primary: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let waits = self
            .voice
            .update(cx, |voice, cx| voice.send_after_words(agent, primary, cx));
        if waits {
            return;
        }
        // Under an ask in a Work only ⌘⏎ settles it: Return sends a message, or does nothing
        // where the ask has no chat to send one to.
        let settles = (self.composing(agent)).is_some_and(|composing| composing.settles.is_some());
        if settles && primary {
            return self.settle_from(agent, window, cx);
        }
        if settles && matches!(About::of(agent), Some(About::Call(_))) {
            return;
        }
        match About::of(agent) {
            Some(About::Call(call)) => return self.take_request_call(call, None, window, cx),
            Some(About::Page { .. }) => return self.write_about_page(agent, primary, window, cx),
            Some(About::Work { .. }) => return self.write_about_work(agent, primary, window, cx),
            Some(About::Note(call)) => return self.follow_up(call, agent, window, cx),
            None => {}
        }
        let preparing = self
            .chats
            .open
            .get(agent)
            .and_then(|chat| chat.composer.as_ref())
            .is_some_and(|composing| matches!(composing.stage, ComposeStage::Worktree { .. }));
        if preparing || self.hold_for_install(agent, cx) {
            return;
        }
        if let Some(chat) = self.chats.open.get(agent) {
            let typed = (chat.composer.as_ref())
                .is_some_and(|composing| !composing.draft.read(cx).value().trim().is_empty());
            if typed {
                chat.sending_first(cx);
            }
        }
        if self.starts_in_worktree(agent, cx) {
            let text = self
                .chats
                .open
                .get(agent)
                .and_then(|chat| Some(chat.composer.as_ref()?.content(cx).text().to_string()))
                .unwrap_or_default();
            return self.begin_worktree(agent, text, cx);
        }
        let Some(composing) = self
            .chats
            .open
            .get(agent)
            .and_then(|chat| chat.composer.as_ref())
        else {
            return;
        };
        let draft = composing.draft.clone();
        let outgoing = composing.outgoing(cx);
        let content = composing.content(cx);
        let text = content.text().trim().to_owned();
        if text.is_empty() && outgoing.0.is_empty() {
            if primary {
                self.answer(
                    agent,
                    |chat, open| {
                        chat.send_answers(open)
                            .map(Into::into)
                            .or_else(|| chat.steer_waiting(agent).map(Into::into))
                    },
                    cx,
                );
                self.parts.redraw(&self.parts.stage, cx);
            }
            return;
        }
        let unknown = self
            .chats
            .open
            .get(agent)
            .and_then(|chat| chat.unknown_command(&text))
            .map(|name| t!("/{name} is not available in this session", name = name));
        if let Some(refused) = unknown {
            if let Some(composing) = self
                .chats
                .open
                .get_mut(agent)
                .and_then(|chat| chat.composer.as_mut())
            {
                composing.set_refusal(refused, false);
            }
            self.redraw_composer(agent, cx);
            self.parts.redraw(&self.parts.stage, cx);
            return;
        }
        let sent = composing.held(cx);
        let queue = !self.sends_as_steer(primary);
        self.answer(
            agent,
            |chat, open| {
                let answering = chat.sent(agent, text, outgoing, queue, open);
                if let Some(composing) = chat.composer.as_mut() {
                    if matches!(
                        answering,
                        Some(Answering::Ask(Ask::Chat(
                            ChatAsk::Prompt { .. } | ChatAsk::Steer { .. }
                        )))
                    ) {
                        composing.stage = ComposeStage::Sent(sent);
                    } else if matches!(composing.stage, ComposeStage::Sent(_)) {
                        composing.stage = ComposeStage::Writing;
                    }
                }
                answering
            },
            cx,
        );
        draft.update(cx, |draft, cx| draft.set_value("", window, cx));
        self.keep_draft(agent, cx);
        self.redraw_composer(agent, cx);
        self.parts.redraw(&self.parts.stage, cx);
    }

    /// Changes the chat of `agent` with its open questions to hand, and asks the core what that asks.
    pub fn answer(
        &mut self,
        agent: &str,
        change: impl FnOnce(&mut Chat, &[&Question]) -> Option<Answering>,
        cx: &mut Context<Self>,
    ) {
        let open: Vec<&Question> = self
            .feeds
            .questions_outside_calls()
            .filter(|question| question.asks(agent))
            .collect();
        if let Some(ask) = self
            .chats
            .open
            .get_mut(agent)
            .and_then(|chat| change(chat, &open))
        {
            self.ask_answering(agent, ask, cx);
        }
    }

    /// Lets go of the questions `keep` turns down, of this host and of the host in front.
    pub fn keep_questions(&mut self, keep: impl Fn(&Question) -> bool) {
        self.feeds.this.questions.retain(&keep);
        if let Some(front) = self.feeds.front_mut() {
            front.questions.retain(keep);
        }
    }

    /// The live permission mode shown in the composer and menus: optimistic user
    /// selection first, then running chat head, then persisted workspace agent.
    pub(crate) fn effective_permission_mode(&self, agent: &str) -> Option<PermissionMode> {
        if let Some(opt) = self.chats.optimistic_modes.get(agent) {
            return Some(opt.mode);
        }
        self.authoritative_permission_mode(agent)
    }

    pub(crate) fn authoritative_permission_mode(&self, agent: &str) -> Option<PermissionMode> {
        self.chats
            .open
            .get(agent)
            .filter(|chat| chat.mark.is_some())
            .and_then(|chat| chat.state.as_ref())
            .map(|head| head.permission_mode)
            .or_else(|| self.saved_agent(agent).map(|saved| saved.permission_mode))
            .or_else(|| {
                self.chats
                    .open
                    .get(agent)
                    .and_then(|chat| chat.state.as_ref())
                    .map(|head| head.permission_mode)
            })
    }

    pub(crate) fn reconcile_optimistic_mode(&mut self, agent: &str) -> bool {
        let Some(opt) = self.chats.optimistic_modes.get(agent).copied() else {
            return false;
        };
        if opt.in_flight {
            return false;
        }
        let confirmed = self.authoritative_permission_mode(agent) == Some(opt.mode);
        let expired = opt
            .settled_at
            .is_some_and(|at| at.elapsed() >= std::time::Duration::from_secs(2));
        if confirmed || expired {
            self.chats.optimistic_modes.remove(agent);
            return true;
        }
        false
    }

    /// Whether the agent asks before it acts, flipped optimistically in UI and
    /// reconciled with the core in strict per-agent click order.
    pub fn switch_mode(&mut self, agent: &str, mode: PermissionMode, cx: &mut Context<Self>) {
        let generation = crate::chat::next_mode_generation();
        self.chats.optimistic_modes.insert(
            agent.to_owned(),
            crate::chat::OptimisticMode {
                mode,
                generation,
                in_flight: true,
                settled_at: None,
            },
        );
        self.redraw_composer(agent, cx);
        self.parts.redraw_set(crate::workbench::PartSet::AGENTS, cx);
        self.ask_chat(ChatAsk::Mode {
            agent: agent.to_owned(),
            mode,
            generation,
        });
    }
}

struct PickerInputs<'a> {
    provider: &'a str,
    profile: Option<&'a str>,
    model_provider: Option<&'a str>,
    started: bool,
    reads_models: bool,
    head_model: Option<ConfigPicker>,
    head_effort: Option<ConfigPicker>,
    saved_model: Option<&'a str>,
    saved_effort: Option<&'a str>,
    launchers: &'a [sikemux_view::workspace::LauncherInfo],
}

fn is_synthetic_single_model(picker: &ConfigPicker) -> bool {
    let [choice] = picker.choices.as_slice() else {
        return false;
    };
    !choice.value.is_empty() && choice.label == choice.value && choice.description.is_none()
}

fn choice_count(picker: &ConfigPicker) -> usize {
    let native = picker
        .choices
        .iter()
        .filter(|choice| !choice.value.starts_with("sikemux-"))
        .count();
    if native > 0 {
        native
    } else {
        picker.choices.len()
    }
}

/// Picks the best launcher catalog for `provider` and optional `profile`: keeps `exact_id`
/// whenever it is non-synthetic and non-truncated, falling back to the richest live sibling
/// when the selected profile holds an empty, synthetic, or truncated cache.
pub(super) fn best_model_launcher<'a>(
    provider: &str,
    profile: Option<&str>,
    launchers: &'a [sikemux_view::workspace::LauncherInfo],
) -> Option<&'a sikemux_view::workspace::LauncherInfo> {
    let exact_id = profile.map(|profile| format!("{provider}:{profile}"));
    let candidates: Vec<_> = launchers
        .iter()
        .filter_map(|launcher| {
            (launcher.provider == provider)
                .then_some(launcher.model.as_ref())
                .flatten()
                .filter(|model| !model.choices.is_empty())
                .map(|model| {
                    (
                        launcher,
                        is_synthetic_single_model(model),
                        choice_count(model),
                    )
                })
        })
        .collect();
    let max_count = candidates
        .iter()
        .filter(|(_, synthetic, _)| !*synthetic)
        .map(|(_, _, count)| *count)
        .max()
        .unwrap_or(0);
    candidates
        .into_iter()
        .max_by_key(|(launcher, synthetic, count)| {
            (
                !*synthetic,
                count.saturating_mul(2) >= max_count,
                exact_id.as_deref() == Some(launcher.id.as_str()),
                *count,
                launcher.id == provider,
            )
        })
        .map(|(launcher, _, _)| launcher)
}

fn launcher_catalog<'a>(
    provider: &str,
    profile: Option<&str>,
    launchers: &'a [sikemux_view::workspace::LauncherInfo],
) -> (Option<&'a ConfigPicker>, Option<&'a ConfigPicker>) {
    let exact_id = profile.map(|profile| format!("{provider}:{profile}"));
    let exact = exact_id
        .as_deref()
        .and_then(|id| launchers.iter().find(|launcher| launcher.id == id))
        .or_else(|| launchers.iter().find(|launcher| launcher.id == provider));
    let model_owner = best_model_launcher(provider, profile, launchers);
    let model = model_owner.and_then(|launcher| launcher.model.as_ref());
    let effort = model_owner
        .and_then(|launcher| launcher.effort.as_ref())
        .filter(|effort| !effort.choices.is_empty())
        .or_else(|| {
            exact
                .and_then(|launcher| launcher.effort.as_ref())
                .filter(|effort| !effort.choices.is_empty())
        })
        .or_else(|| {
            launchers.iter().find_map(|launcher| {
                (launcher.provider == provider)
                    .then_some(launcher.effort.as_ref())
                    .flatten()
                    .filter(|effort| !effort.choices.is_empty())
            })
        });
    (model, effort)
}

/// Resolves the composer's model and effort pickers from the chat head, falling back to the
/// host's cached launcher catalog when a chat session is unstarted, stopped, or degraded
/// (empty or synthetic single-raw-id model list). Never fabricates effort options for a
/// healthy live session whose current model genuinely has none.
fn resolve_pickers(inputs: PickerInputs<'_>) -> (Option<ConfigPicker>, Option<ConfigPicker>) {
    let (catalog_model, catalog_effort) =
        launcher_catalog(inputs.provider, inputs.profile, inputs.launchers);
    let head_missing = inputs
        .head_model
        .as_ref()
        .is_none_or(|picker| picker.choices.is_empty());
    let head_synthetic = inputs
        .head_model
        .as_ref()
        .is_some_and(is_synthetic_single_model);
    let catalog_is_richer = catalog_model.is_some_and(|catalog| {
        catalog.choices.len() > 1
            || catalog
                .choices
                .iter()
                .any(|choice| choice.label != choice.value || choice.description.is_some())
    });

    let mut used_catalog_model = false;
    let model = if inputs.model_provider.is_none()
        && (head_missing || (head_synthetic && catalog_is_richer))
    {
        if let Some(catalog) = catalog_model {
            used_catalog_model = true;
            let mut hydrated = catalog.clone();
            if let Some(current) = inputs
                .head_model
                .as_ref()
                .map(|picker| picker.current.as_str())
                .filter(|value| !value.is_empty())
                .or_else(|| inputs.saved_model.filter(|value| !value.is_empty()))
            {
                hydrated.current = current.to_owned();
            }
            Some(hydrated)
        } else {
            inputs.head_model
        }
    } else {
        inputs.head_model
    };

    let head_has_effort = inputs
        .head_effort
        .as_ref()
        .is_some_and(|picker| !picker.choices.is_empty());
    let fallback_effort = (!inputs.started || used_catalog_model || head_missing || head_synthetic)
        .then_some(catalog_effort)
        .flatten();
    let effort = if head_has_effort {
        inputs.head_effort
    } else if let Some(catalog) = fallback_effort {
        let mut hydrated = catalog.clone();
        if let Some(current) = inputs
            .head_effort
            .as_ref()
            .map(|picker| picker.current.as_str())
            .filter(|value| !value.is_empty())
            .or_else(|| inputs.saved_effort.filter(|value| !value.is_empty()))
            .filter(|value| hydrated.choices.iter().any(|choice| choice.value == *value))
        {
            hydrated.current = current.to_owned();
        }
        Some(hydrated)
    } else {
        inputs.head_effort.or_else(|| {
            inputs.reads_models.then(|| ConfigPicker {
                id: "effort".into(),
                current: inputs
                    .saved_effort
                    .map(str::to_owned)
                    .unwrap_or_else(|| t!("Effort").into()),
                choices: Vec::new(),
            })
        })
    };

    (model, effort)
}

#[cfg(test)]
mod picker_tests {
    use super::*;
    use sikemux_view::workspace::{ConfigChoice, LauncherInfo};

    fn choice(value: &str, label: &str, is_default: bool) -> ConfigChoice {
        ConfigChoice {
            value: value.into(),
            label: label.into(),
            description: None,
            is_default,
            superseded: false,
            maker: None,
        }
    }

    fn antigravity_launchers() -> Vec<LauncherInfo> {
        let model = ConfigPicker {
            id: "model".into(),
            current: "gemini-4-neon".into(),
            choices: vec![
                choice("gemini-4-neon", "Gemini Neon", true),
                choice("gemini-4-carbon", "Gemini Carbon", false),
            ],
        };
        let effort = ConfigPicker {
            id: "thought_level".into(),
            current: "high".into(),
            choices: vec![
                choice("low", "Low", false),
                choice("medium", "Medium", false),
                choice("high", "High", true),
                choice("xhigh", "Extra high", false),
            ],
        };
        vec![
            LauncherInfo {
                id: "antigravity:builtin-antigravity".into(),
                provider: "antigravity".into(),
                label: "Antigravity".into(),
                permission_mode: PermissionMode::Bypass,
                config_options: serde_json::Value::Null,
                status: None,
                model: None,
                effort: None,
                recent_models: Vec::new(),
            },
            LauncherInfo {
                id: "antigravity:profile-kishore".into(),
                provider: "antigravity".into(),
                label: "Kishore Ruby".into(),
                permission_mode: PermissionMode::Bypass,
                config_options: serde_json::Value::Null,
                status: None,
                model: Some(model),
                effort: Some(effort),
                recent_models: Vec::new(),
            },
        ]
    }

    #[test]
    fn degraded_ready_chat_with_empty_head_falls_back_to_sibling_antigravity_catalog() {
        let launchers = antigravity_launchers();
        let (model, effort) = resolve_pickers(PickerInputs {
            provider: "antigravity",
            profile: Some("builtin-antigravity"),
            model_provider: None,
            started: true,
            reads_models: false,
            head_model: None,
            head_effort: None,
            saved_model: None,
            saved_effort: Some("medium"),
            launchers: &launchers,
        });
        let model = model.expect("models should populate from sibling account");
        assert_eq!(model.choices.len(), 2);
        assert_eq!(
            model.choices.first().map(|choice| choice.label.as_str()),
            Some("Gemini Neon")
        );
        let effort = effort.expect("effort should populate from sibling account");
        assert_eq!(effort.id, "thought_level");
        assert_eq!(effort.current, "medium");
        assert_eq!(effort.choices.len(), 4);
    }

    #[test]
    fn synthetic_single_raw_model_with_no_effort_hydrates_to_full_catalog_and_efforts() {
        let launchers = antigravity_launchers();
        let synthetic = ConfigPicker {
            id: "model".into(),
            current: "gemini-4-neon".into(),
            choices: vec![choice("gemini-4-neon", "gemini-4-neon", false)],
        };
        let (model, effort) = resolve_pickers(PickerInputs {
            provider: "antigravity",
            profile: Some("builtin-antigravity"),
            model_provider: None,
            started: false,
            reads_models: false,
            head_model: Some(synthetic),
            head_effort: None,
            saved_model: Some("gemini-4-neon"),
            saved_effort: Some("high"),
            launchers: &launchers,
        });
        let model = model.expect("model hydrated");
        assert_eq!(model.current, "gemini-4-neon");
        assert_eq!(model.choices.len(), 2);
        assert_eq!(
            model.choices.first().map(|choice| choice.label.as_str()),
            Some("Gemini Neon")
        );
        let effort = effort.expect("effort hydrated");
        assert_eq!(effort.choices.len(), 4);
        assert_eq!(effort.current, "high");
    }

    #[test]
    fn retired_unknown_model_still_shows_all_live_models_and_efforts() {
        let launchers = antigravity_launchers();
        let (model, effort) = resolve_pickers(PickerInputs {
            provider: "antigravity",
            profile: Some("profile-kishore"),
            model_provider: None,
            started: false,
            reads_models: false,
            head_model: None,
            head_effort: None,
            saved_model: Some("MODEL_PLACEHOLDER_M532"),
            saved_effort: None,
            launchers: &launchers,
        });
        let model = model.expect("live models remain pickable");
        assert_eq!(model.current, "MODEL_PLACEHOLDER_M532");
        assert_eq!(model.choices.len(), 2);
        let effort = effort.expect("efforts remain pickable");
        assert_eq!(effort.choices.len(), 4);
    }

    #[test]
    fn healthy_live_session_without_effort_does_not_fabricate_catalog_efforts() {
        let launchers = antigravity_launchers();
        let live_model = ConfigPicker {
            id: "model".into(),
            current: "gemini-no-think".into(),
            choices: vec![
                choice("gemini-no-think", "Gemini Instant", false),
                choice("gemini-4-neon", "Gemini Neon", true),
            ],
        };
        let (model, effort) = resolve_pickers(PickerInputs {
            provider: "antigravity",
            profile: Some("profile-kishore"),
            model_provider: None,
            started: true,
            reads_models: false,
            head_model: Some(live_model),
            head_effort: None,
            saved_model: Some("gemini-no-think"),
            saved_effort: None,
            launchers: &launchers,
        });
        assert_eq!(model.unwrap().current, "gemini-no-think");
        assert!(effort.is_none());
    }
}
