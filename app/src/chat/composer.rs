use crate::ui::Clicks;
use crate::workbench::actions;
use std::cell::Cell;
use std::f32::consts::FRAC_PI_2;
use std::rc::Rc;

use gpui_kit::base::input::InlineTokenContext;
use gpui_kit::base::{Button as BaseButton, Popover, Selectable};
use gpui_kit::component::button::{Button as KitButton, ButtonVariants};
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::menu::DropdownMenu;
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, radians, size, Anchor, AnyElement, AnyView, App, ClickEvent, ClipboardItem, ElementId,
    Entity, Focusable, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement,
    RenderOnce, SharedString, StatefulInteractiveElement, Styled, Transformation, Window,
};
use sikemux_view::chat::{Compactions, ContextUsage, ExpiredCache};
use sikemux_view::workspace::ConfigPicker;
use sikemux_wire::protocol::PermissionMode;

use crate::chat::model_picker::Picked;
use crate::icons::Icon;
use crate::motion::{Curve, Ease};
use crate::theme::{
    self, radius_3, Tokens, SPACE_0, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, SPACE_4,
    TEXT_2XS, TEXT_2XS_H, TEXT_3XS_H, TEXT_SM, TEXT_XS,
};
use crate::ui::{self, DockMenu, IconButton};
use crate::workbench::Workbench;

pub type Act = Rc<dyn Fn(&mut Window, &mut App)>;
/// Turns summarising before the next message on or off.
pub type Summarise = Rc<dyn Fn(bool, &mut Window, &mut App)>;
pub type PickMode = Rc<dyn Fn(PermissionMode, &mut Window, &mut App)>;

/// The permission modes an agent can switch between, the one in force, and what picking one does;
/// `held` while a change is still on its way or the agent waits on a permission.
pub struct Modes {
    pub current: PermissionMode,
    pub offered: Vec<PermissionMode>,
    pub held: bool,
    pub pick: PickMode,
    /// The agent's own ways of working, such as OpenCode's build and plan, and what picking
    /// one does.
    pub work: Option<(ConfigPicker, Pick)>,
}

/// The line under the composer: why the last message did not go, with what to do about it, or
/// what it waits for.
pub enum Notice {
    Refused(SharedString, Option<(SharedString, Act)>),
    Waiting(SharedString),
    /// Something just done, and how to take it back.
    Done(SharedString, (SharedString, Act)),
}
pub type Pick = Rc<dyn Fn(&str, &str, &mut Window, &mut App)>;
type Paste = Rc<dyn Fn(&ClipboardItem, &mut Window, &mut App) -> bool>;
type Chip = Rc<dyn Fn(&InlineTokenContext, &mut Window, &mut App) -> AnyElement>;
type DrawAside = Box<dyn FnOnce(bool) -> AnyElement>;

/// Wraps a chip of the strip, such as the project's name, in the picker it opens.
pub type ChipMenu = Box<dyn FnOnce(BaseButton) -> Popover>;

/// How much room a control at the end of the bar needs.
#[derive(Clone, Copy)]
pub struct AsideRoom {
    /// The composer's width from which it keeps its words.
    pub labelled_from: f32,
    /// What it takes from the bar once it has dropped them.
    pub bare: f32,
}

/// Where the chat runs, docked on its composer: the host, the project and its branch or
/// worktree on the left, active triggers and the account on the right.
pub struct Strip {
    /// The account host the chat runs on, or none for this one.
    pub host: Option<SharedString>,
    /// Another host is linked, so the line says which one the chat runs on.
    pub names_host: bool,
    pub host_kind: sikemux_view::device::HostKind,
    /// The picker the host opens, until the first message says where the work is.
    pub hosts: Option<ChipMenu>,
    /// The project's name, until the first message says where the work is.
    pub project: Option<SharedString>,
    /// The project's folder, which its name's tooltip gives.
    pub path: SharedString,
    /// The branch the chat works on, and what its tooltip says of it.
    pub branch: Option<(SharedString, SharedString)>,
    /// The switcher the project's name opens, until the first message says where the work is.
    pub moves: Option<ChipMenu>,
    pub worktree: Option<AnyElement>,
    /// A worktree agent's pull request, beside the worktree.
    pub pull: Option<AnyElement>,
    /// Team threads open on the chat's project, right-aligned; it opens the one in front.
    pub team: Option<AnyElement>,
    /// Active triggers and project automations, right-aligned quiet telemetry.
    pub listening: Option<AnyElement>,
    pub account: Option<AnyElement>,
    /// Why smart accounts started this new chat on its account, said beside the account until
    /// the first message.
    pub picked: Option<SharedString>,
    /// What a new chat still does while its org's server cannot be reached.
    pub offline: Option<SharedString>,
    /// Nothing is sent yet, so the line sits on a new chat's glow and is drawn in full ink.
    pub fresh: bool,
    /// The project is on its way to another host, where the chat goes next: the host says so.
    pub sync: Option<HostSync>,
}

impl Strip {
    /// Nothing in it is worth a line under the box.
    fn is_empty(&self) -> bool {
        !self.names_host
            && self.project.is_none()
            && self.branch.is_none()
            && self.worktree.is_none()
            && self.pull.is_none()
            && self.team.is_none()
            && self.listening.is_none()
            && self.account.is_none()
            && self.sync.is_none()
    }
}

/// A new chat's project going to another host, as its host chip says it until the chat is there.
pub struct HostSync {
    pub host: SharedString,
    pub host_kind: sikemux_view::device::HostKind,
    /// The copy is there, and the chat is moving onto it.
    pub ready: bool,
    /// Leaves the chat where it is.
    pub cancel: Act,
}

/// A chat's composer: its draft, and the bar of what the chat lets the person change, as the
/// chat says. It keeps no state of its own.
/// Says the model menu opened or shut.
pub type Opened = Rc<dyn Fn(bool, &mut App)>;

#[derive(IntoElement)]
pub struct Composer {
    draft: Entity<TextareaState>,
    provider: String,
    agent_label: SharedString,
    strip: Option<Strip>,
    ready: bool,
    running: bool,
    steers: Option<bool>,
    modes: Option<Modes>,
    pickers: Option<(Option<ConfigPicker>, Option<ConfigPicker>, Pick)>,
    /// The model menu, which before the chat starts also moves it to another agent or paying
    /// provider; the strip picks the account.
    model_menu: Option<(Picked, Entity<Workbench>)>,
    model_open: Option<(bool, Opened)>,
    usage: Option<ContextUsage>,
    compactions: Option<Compactions>,
    /// The chat's prompt cache expired, and what flips summarising before the next message.
    expired: Option<(ExpiredCache, Summarise)>,
    /// The files going with the message, the button that picks more, what a paste of
    /// files or pictures does, and how the draft draws the tags that name them.
    attachments: Option<(Option<AnyElement>, Act, Paste, Chip)>,
    /// What the word at the caret is offered, docked over the top edge.
    menu: Option<DockMenu>,
    /// The + picks folders as well as files.
    folders: bool,
    /// The Stash in the + menu: how many items are new, whether its tray is open, and what
    /// opens it.
    stash: Option<(usize, bool, Act)>,
    /// The Stash's tray, docked over the top edge.
    tray: Option<AnyElement>,
    notice: Option<Notice>,
    /// What takes a SnapShot of another app's window into the draft.
    snapshot: Option<Act>,
    /// The mic, what the box shows in place of its draft and bar while words are spoken into
    /// it, and whether a live call is on with what its button does.
    dictation: Option<AnyView>,
    inline_dictation: Option<crate::voice::dictation::InlineDictation>,
    live_call: Option<(bool, Act)>,
    /// A control of the composer's owner at the end of the bar, before the mic and send, told
    /// whether it keeps its words.
    aside: Option<(AsideRoom, DrawAside)>,
    /// Controls of the composer's owner at the start of the bar, after the attach button.
    leading: Option<AnyElement>,
    /// Optional chip row drawn at the top of the composer above the input.
    header: Option<AnyElement>,
    /// Words on the send button in place of its arrow.
    send_label: Option<SharedString>,
    /// The composer answers an ask: once something is written it shows `Answer`, beside
    /// `Ask in chat` when the asker has a chat.
    answers: Option<Option<Act>>,
    /// Allows sending even while the draft text and attachments are empty (e.g. a bound pick chip).
    can_send_empty: bool,
    /// Send waits on something outside the draft, such as a title its owner asks for.
    send_held: bool,
    /// The chat's text size, as a share of its designed size.
    text_scale: f32,
    /// What the empty draft says.
    hint: SharedString,
    /// The hint is what the agent predicts the person sends next, so Tab is shown beside it.
    suggested: bool,
    /// Stands one line tall until more is written and lets nothing behind it show through, as
    /// under a page or in a modal.
    slim: bool,
    lines: usize,
    /// Fills its container instead of capping at the chat column width.
    full_width: bool,
    /// Send takes a click of the mouse alone, never a key, as a step to production must.
    send_by_mouse: bool,
    on_send: Act,
    on_stop: Act,
}

impl Composer {
    pub fn new(
        draft: &Entity<TextareaState>,
        provider: &str,
        agent_label: impl Into<SharedString>,
        on_send: Act,
        on_stop: Act,
    ) -> Self {
        Self {
            draft: draft.clone(),
            provider: provider.to_owned(),
            agent_label: agent_label.into(),
            strip: None,
            ready: false,
            running: false,
            steers: Some(true),
            modes: None,
            pickers: None,
            model_menu: None,
            model_open: None,
            usage: None,
            compactions: None,
            expired: None,
            attachments: None,
            folders: false,
            menu: None,
            stash: None,
            tray: None,
            notice: None,
            snapshot: None,
            dictation: None,
            inline_dictation: None,
            live_call: None,
            aside: None,
            leading: None,
            header: None,
            send_label: None,
            answers: None,
            can_send_empty: false,
            send_held: false,
            text_scale: 1.,
            hint: SharedString::default(),
            suggested: false,
            slim: false,
            lines: 2,
            full_width: false,
            send_by_mouse: false,
            on_send,
            on_stop,
        }
    }

    /// How many lines tall its draft is while it holds fewer.
    pub fn lines(mut self, lines: usize) -> Self {
        self.lines = lines;
        self
    }

    pub fn slim(mut self) -> Self {
        self.slim = true;
        self
    }

    pub fn full_width(mut self) -> Self {
        self.full_width = true;
        self
    }

    pub fn send_by_mouse(mut self, by_mouse: bool) -> Self {
        self.send_by_mouse = by_mouse;
        self
    }

    pub fn hint(mut self, hint: impl Into<SharedString>) -> Self {
        self.hint = hint.into();
        self
    }

    pub fn suggested(mut self, suggested: bool) -> Self {
        self.suggested = suggested;
        self
    }

    pub fn leading(mut self, leading: AnyElement) -> Self {
        self.leading = Some(leading);
        self
    }

    pub fn header(mut self, header: AnyElement) -> Self {
        self.header = Some(header);
        self
    }

    pub fn can_send_empty(mut self, allow: bool) -> Self {
        self.can_send_empty = allow;
        self
    }

    pub fn hold_send(mut self, held: bool) -> Self {
        self.send_held = held;
        self
    }

    pub fn send_label(mut self, label: impl Into<SharedString>) -> Self {
        self.send_label = Some(label.into());
        self
    }

    pub fn answers(mut self, ask_in_chat: Option<Act>) -> Self {
        self.answers = Some(ask_in_chat);
        self
    }

    pub fn strip(mut self, strip: Option<Strip>) -> Self {
        self.strip = strip;
        self
    }

    pub fn ready(mut self, ready: bool) -> Self {
        self.ready = ready;
        self
    }

    pub fn running(mut self, running: bool) -> Self {
        self.running = running;
        self
    }

    /// Sending while a turn runs steers into it, else it queues behind it. With `None`, ⌘↵ does
    /// the same as Return and Send says neither.
    pub fn steers(mut self, steers: impl Into<Option<bool>>) -> Self {
        self.steers = steers.into();
        self
    }

    /// The switch between the agent's permission modes, for an agent that can switch;
    /// `held` while a change of it is still on its way or the agent waits on a permission.
    pub fn modes(mut self, modes: Modes) -> Self {
        self.modes = Some(modes);
        self
    }

    pub fn pickers(
        mut self,
        model: Option<ConfigPicker>,
        effort: Option<ConfigPicker>,
        pick: Pick,
    ) -> Self {
        self.pickers = Some((model, effort, pick));
        self
    }

    pub fn model_menu(mut self, picked: Picked, bench: Entity<Workbench>) -> Self {
        self.model_menu = Some((picked, bench));
        self
    }

    /// Holds the model menu open or shut from outside, as `/model` opens it.
    pub fn model_open(mut self, open: bool, opened: Opened) -> Self {
        self.model_open = Some((open, opened));
        self
    }

    pub fn attachments<E: IntoElement>(
        mut self,
        tiles: Option<AnyElement>,
        on_add: Act,
        on_paste: Paste,
        chip: impl Fn(&InlineTokenContext, &mut Window, &mut App) -> E + 'static,
    ) -> Self {
        let chip: Chip =
            Rc::new(move |token, window, cx| chip(token, window, cx).into_any_element());
        self.attachments = Some((tiles, on_add, on_paste, chip));
        self
    }

    pub fn folders(mut self, folders: bool) -> Self {
        self.folders = folders;
        self
    }

    pub fn snapshot(mut self, take: Act) -> Self {
        self.snapshot = Some(take);
        self
    }

    pub fn dictation(mut self, mic: impl Into<AnyView>) -> Self {
        self.dictation = Some(mic.into());
        self
    }

    pub fn inline_dictation(
        mut self,
        inline: Option<crate::voice::dictation::InlineDictation>,
    ) -> Self {
        self.inline_dictation = inline;
        self
    }

    pub fn live_call(mut self, active: bool, toggle: Act) -> Self {
        self.live_call = Some((active, toggle));
        self
    }

    pub fn aside<E: IntoElement>(
        mut self,
        room: AsideRoom,
        aside: impl FnOnce(bool) -> E + 'static,
    ) -> Self {
        self.aside = Some((room, Box::new(move |roomy| aside(roomy).into_any_element())));
        self
    }

    pub fn text_scale(mut self, scale: f32) -> Self {
        self.text_scale = scale;
        self
    }

    pub fn notice(mut self, notice: Option<Notice>) -> Self {
        self.notice = notice;
        self
    }

    /// Says `notice` when the composer has nothing more pressing to say.
    pub fn stash(mut self, fresh: usize, open: bool, toggle: Act) -> Self {
        self.stash = Some((fresh, open, toggle));
        self
    }

    pub fn tray(mut self, tray: Option<AnyElement>) -> Self {
        self.tray = tray;
        self
    }

    pub fn menu(mut self, menu: Option<DockMenu>) -> Self {
        self.menu = menu;
        self
    }

    pub fn usage(mut self, usage: Option<ContextUsage>, compactions: Option<Compactions>) -> Self {
        self.usage = usage;
        self.compactions = compactions;
        self
    }

    pub fn expired(mut self, expired: Option<(ExpiredCache, Summarise)>) -> Self {
        self.expired = expired;
        self
    }
}

impl RenderOnce for Composer {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Tokens::get(cx).clone();
        let fill = Hsla {
            a: t.surface_composer.a * COMPOSER_SOLID,
            ..t.surface_composer
        };
        // A browser page behind the box cannot be blurred, so nothing of it shows through.
        let fill = match self.slim {
            true => theme::page_ground(&t).blend(fill),
            false => crate::see_through::chat_box(fill, &t),
        };
        let (tiles, on_add, on_paste, chip) = match self.attachments {
            Some((tiles, on_add, on_paste, chip)) => {
                (tiles, Some(on_add), Some(on_paste), Some(chip))
            }
            None => (None, None, None, None),
        };
        let written = tiles.is_some() || !self.draft.read(cx).value().trim().is_empty();
        let drafted = !self.send_held && (self.can_send_empty || written);
        let text_size = px(14.5 * self.text_scale);
        let thin = !self.slim && crate::see_through::chat_boxes_thin(&t);
        let hint = self.draft.read(cx).value().is_empty().then(|| {
            let ink = match thin {
                true => t.text_tertiary,
                false => t.text_disabled,
            };
            let words = (self.hint.clone(), ink, text_size, self.lines);
            draft_hint(words, self.suggested, cx)
        });
        let stopping = self.running && !drafted;
        let job = crate::motion::follow(
            ElementId::NamedInteger("composer-send-job".into(), self.draft.entity_id().as_u64()),
            if stopping { 1. } else { 0. },
            SEND_TURN,
            window,
            cx,
        );
        let focused = self.draft.focus_handle(cx).contains_focused(window, cx);
        // What a composer without a line under its box is laid over leaves no room for hints.
        let hints = self.strip.is_some();
        // The tallest of the bar's buttons: the mode chip where there is one, or else Send.
        let bar = px(if self.modes.is_some() { 31. } else { 30. });
        let dictation = self.inline_dictation.map(|dictation| {
            let draft = self.draft.read(cx);
            let (value, caret) = (draft.value(), draft.selected_range().start);
            let (before, after) = value.split_at_checked(caret).unwrap_or((&value, ""));
            let key =
                ElementId::NamedInteger("composer-heard".into(), self.draft.entity_id().as_u64());
            (
                hints.then(|| dictation.promise(cx)).flatten(),
                dictation.words((before, after), text_size, self.lines as f32, cx),
                dictation.controls(key, bar, thin, cx),
            )
        });
        let dictating = dictation.is_some();
        let edge = crate::motion::fade(
            &ElementId::NamedInteger("composer-edge".into(), self.draft.entity_id().as_u64()),
            "border",
            if focused || dictating {
                t.border_strong
            } else {
                t.border
            },
            FOCUS_EDGE,
            window,
            cx,
        );
        let settable = self.ready && !self.running;
        let width = window
            .use_keyed_state(
                ElementId::NamedInteger("composer-width".into(), self.draft.entity_id().as_u64()),
                cx,
                |_, _| Rc::new(Cell::new(0.)),
            )
            .read(cx)
            .clone();
        let aside_room = self.aside.as_ref().map(|(room, _)| *room);
        let missing = [
            self.modes.is_some(),
            self.usage.is_some(),
            self.dictation.is_some(),
        ]
        .into_iter()
        .filter(|present| !present)
        .count() as f32;
        let crowd = (f32::from(u8::from(self.snapshot.is_some())) - missing) * CONTROL;
        let (room, labelled) = shape(width.get(), aside_room, crowd);
        let attach = on_add.map(|on_add| add_button(on_add, self.folders, self.stash, thin));
        let mut bar = div()
            .min_h(px(34.))
            .pt(SPACE_2)
            .px(px(3.))
            .pb(px(1.))
            .flex()
            .items_center()
            .gap(px(5.))
            .children(attach);
        if let Some(modes) = self.modes {
            let settable = settable && !modes.held;
            bar = bar.child(mode_chip(modes, settable, &self.agent_label, room, cx));
        }
        let waiting = self
            .model_menu
            .as_ref()
            .is_some_and(|(picked, _)| !picked.locked);
        let model_menu = self.model_menu.map(|(picked, bench)| {
            let enabled = settable || !picked.locked || picked.idle;
            let label = (picked.model.as_ref())
                .filter(|model| !model.current.is_empty())
                .map_or_else(
                    || self.agent_label.to_string(),
                    |model| chosen(model, t!("Model")),
                );
            let effort = picked
                .effort
                .as_ref()
                .map(|effort| chosen(effort, t!("Effort")));
            let face = Face {
                label,
                provider: Some(&self.provider),
                effort,
            };
            let trigger = picker_trigger("model", face, t!("Model"), enabled, room, cx);
            let chat = self.draft.entity_id().to_string();
            let menu = crate::chat::model_picker::around(trigger, &chat, picked, &bench);
            match self.model_open.clone() {
                Some((open, opened)) => menu.open(open).on_open_change(
                    move |open: &bool, _: &mut Window, cx: &mut App| opened(*open, cx),
                ),
                None => menu,
            }
            .min_w_0()
            .flex()
        });
        let has_menu = model_menu.is_some();
        bar = bar.children(model_menu);
        if let Some((model, effort, pick)) = self.pickers {
            bar = bar.children(model.filter(|_| !has_menu).map(|model| {
                picker(
                    model,
                    t!("Model"),
                    Some(&self.provider),
                    settable,
                    pick.clone(),
                    room,
                    cx,
                )
            }));
            bar = bar.children(effort.filter(|_| !has_menu).map(|effort| {
                picker(
                    effort,
                    t!("Reasoning effort"),
                    None,
                    settable || waiting,
                    pick,
                    room,
                    cx,
                )
            }));
        }
        let morph_live =
            !stopping && !drafted && self.send_label.is_none() && self.live_call.is_some();
        let (aux_live, primary_live) = match (self.live_call, morph_live) {
            (Some((active, act)), true) => (
                None,
                Some(crate::voice::call::live_call_button(
                    "composer-live-call",
                    true,
                    active,
                    act,
                    cx,
                )),
            ),
            (Some((active, act)), false) => (
                Some(crate::voice::call::live_call_button(
                    "composer-live-call-aux",
                    false,
                    active,
                    act,
                    cx,
                )),
                None,
            ),
            (None, _) => (None, None),
        };
        let bar = bar
            .children(self.usage.map(|usage| {
                context_meter(usage, self.compactions, self.expired, &self.provider, cx)
            }))
            .children(self.leading)
            .child(div().flex_1())
            .children(self.aside.map(|(_, aside)| aside(labelled)))
            .children(
                self.snapshot
                    .map(|take| snapshot_button(take, cx).quiet(!thin)),
            )
            .children(self.dictation)
            .children(aux_live)
            .children(match (primary_live, self.send_label) {
                _ if self.answers.is_some() => self
                    .answers
                    .filter(|_| written)
                    .map(|ask| answer_buttons(ask, self.on_send, cx).into_any_element()),
                (Some(live_btn), _) => Some(live_btn),
                (None, Some(label)) => {
                    let on_send = self.on_send;
                    let button =
                        ui::Button::new("composer-labelled-send", label, ui::Variant::Primary)
                            .icon(Icon::Send)
                            .disabled(!drafted)
                            .on_click(move |_, window, cx| on_send(window, cx));
                    Some(button.into_any_element())
                }
                (None, None) => Some(
                    send(
                        stopping,
                        drafted,
                        self.steers.filter(|_| self.running),
                        (self.on_send, self.send_by_mouse),
                        self.on_stop,
                        job,
                        cx,
                    )
                    .into_any_element(),
                ),
            });
        let full_width = self.full_width;
        let offline = self.strip.as_mut().and_then(|strip| strip.offline.take());
        let strip = self.strip.filter(|strip| dictating || !strip.is_empty());
        let has_strip = strip.is_some();
        let fresh = strip.as_ref().is_some_and(|strip| strip.fresh);
        // While words are spoken in, the line under the box says dictation works elsewhere too.
        let context = strip.map(|strip| match dictating {
            true => crate::voice::dictation::anywhere(full_width, cx).into_any_element(),
            false => context_line(strip, width.get(), full_width, cx).into_any_element(),
        });
        div()
            .w_full()
            .px(SPACE_4)
            .pb(SPACE_4)
            .flex()
            .flex_col()
            .items_center()
            .on_children_prepainted(move |bounds, window, cx| {
                let composer = bounds.first().map_or(0., |box_| box_.size.width.into());
                let fits = |width| (shape(width, aside_room, crowd), shortens(width, fresh));
                if fits(composer) != fits(width.replace(composer)) {
                    crate::ui::redraw_after_paint(window, cx);
                }
                Drawn::keep(cx, |drawn| Drawn {
                    composer,
                    strip: if has_strip { drawn.strip } else { 0. },
                });
            })
            .children(
                self.notice
                    .map(|notice| notice_line_row(notice, full_width, cx)),
            )
            .child({
                let (promise, words, controls) = match dictation {
                    Some((promise, words, controls)) => (promise, Some(words), Some(controls)),
                    None => (None, None, None),
                };
                let card = div()
                    .relative()
                    .w_full()
                    .when(!full_width, |card| card.max_w(super::column::composer(cx)))
                    .rounded(theme::radius_3());
                #[cfg(test)]
                let card = card.debug_selector(|| "composer-card".into());
                card.children(promise).child(
                    div()
                        .relative()
                        .w_full()
                        .p(SPACE_2)
                        .flex()
                        .flex_col()
                        .border(crate::theme::border())
                        .border_color(edge)
                        .rounded(theme::radius_3())
                        .bg(fill)
                        .when(!self.slim, |box_| box_.backdrop_blur(px(COMPOSER_BLUR)))
                        .children(self.header)
                        .children(tiles)
                        .child(
                            div()
                                .relative()
                                .py(SPACE_0)
                                .min_h(px(14.5
                                    * self.text_scale
                                    * 1.75
                                    * if self.slim { 1. } else { 2.5 }))
                                .children(hint.filter(|_| !dictating))
                                .children(words)
                                // The draft keeps the keyboard under the words heard, unseen.
                                .child(
                                    div()
                                        .when(dictating, |draft| draft.h_0().overflow_hidden())
                                        .child(
                                            Textarea::new(&self.draft)
                                                .aria_label(self.hint)
                                                .appearance(false)
                                                .text_size(px(14.5 * self.text_scale))
                                                .line_height(gpui_kit::relative(1.75))
                                                .text_color(t.text_primary)
                                                .when_some(on_paste, |draft, on_paste| {
                                                    draft.on_paste(move |item, window, cx| {
                                                        on_paste(item, window, cx)
                                                    })
                                                })
                                                .when_some(chip, |draft, chip| {
                                                    draft.token(move |token, window, cx| {
                                                        chip(token, window, cx)
                                                    })
                                                }),
                                        ),
                                ),
                        )
                        .child(match controls {
                            Some(controls) => controls.into_any_element(),
                            None => bar.into_any_element(),
                        })
                        .children(self.menu)
                        .children(self.tray.map(|tray| ui::dock_shell(cx).child(tray))),
                )
            })
            .children(context)
            .children(offline.map(|words| offline_line(words, cx)))
    }
}

/// How far, as a share of their size, a line's letters sit below the middle of its line box,
/// so a key centred on the line is moved down onto them.
const GLYPHS_BELOW_MIDDLE: f32 = 0.05;

/// What the empty draft says, where its first words go, with Tab's key after a suggestion.
fn draft_hint(
    (words, ink, text_size, lines): (SharedString, Hsla, gpui_kit::Pixels, usize),
    suggested: bool,
    cx: &App,
) -> gpui_kit::Div {
    // Rounded as the draft's own lines are, so the first words typed land where these were.
    let line = (text_size * 1.75).round();
    div()
        .absolute()
        .top(px(8.) + SPACE_0)
        .left(px(10.))
        // Long words run to the box's edge, and Tab's key keeps clear of it.
        .right(px(if suggested { 10. } else { 0. }))
        .flex()
        .items_center()
        .gap_x(SPACE_1H)
        .child(
            div()
                .min_w_0()
                .max_h(line * lines as f32)
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(text_size)
                .line_height(line)
                .text_color(ink)
                .child(words),
        )
        .when(suggested, |hint| {
            hint.child(
                ui::keycap("Tab", cx)
                    .relative()
                    .top(text_size * GLYPHS_BELOW_MIDDLE),
            )
        })
}

/// How solid the box is, letting a little of what lies behind it show through, blurred.
const COMPOSER_SOLID: f32 = 0.9;
const COMPOSER_BLUR: f32 = 16.;

/// A one-line notice just above the box: a send refused, something waited on, or something
/// just done with how to take it back.
pub fn notice_line(notice: Notice, cx: &App) -> gpui_kit::Div {
    notice_line_row(notice, false, cx)
}

fn notice_line_row(notice: Notice, full_width: bool, cx: &App) -> gpui_kit::Div {
    let t = Tokens::get(cx).clone();
    let line = div()
        .w_full()
        .when(!full_width, |line| line.max_w(super::column::composer(cx)))
        .pb(SPACE_1H)
        .px(SPACE_2H)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .text_size(crate::theme::ui_text(TEXT_XS));
    match notice {
        Notice::Refused(words, action) => {
            line.text_color(t.danger)
                .child(words)
                .children(action.map(|(label, act)| {
                    ui::sign_in::link("composer-notice-action", label, cx)
                        .clicks(move |_, window, cx| act(window, cx))
                }))
        }
        Notice::Waiting(words) => {
            line.child(ui::shimmer::shimmer("composer-notice-waiting", words))
        }
        Notice::Done(words, (label, act)) => line
            .text_color(t.text_secondary)
            .child(ui::icon(Icon::Check, 12.).text_color(t.live))
            .child(words)
            .child(div().text_color(t.text_disabled).child("·"))
            .child(
                ui::sign_in::link("composer-notice-undo", label, cx)
                    .clicks(move |_, window, cx| act(window, cx)),
            ),
    }
}

/// Under a new chat whose org's server cannot be reached: what the chat still does.
fn offline_line(words: SharedString, cx: &App) -> gpui_kit::Div {
    div()
        .pt(SPACE_2)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .text_size(crate::theme::ui_text(TEXT_XS))
        .text_color(Tokens::get(cx).text_tertiary)
        .child(ui::dot(ui::Tone::Idle, cx))
        .child(words)
}

/// Where the chat runs, quietly under the box and always on one row: its host, project and
/// branch on the left, active triggers and its account at the right. When both don't fit the
/// names shorten, the branch first, and the counts and marks stay whole.
fn context_line(mut strip: Strip, width: f32, full_width: bool, cx: &App) -> impl IntoElement {
    let short = shortens(width, strip.fresh);
    if short && strip.fresh {
        // The project's automations are not this chat's, and the worktree mark is a branch's.
        strip.listening = None;
        strip.picked = None;
        strip.branch = strip.branch.filter(|_| strip.worktree.is_none());
    }
    let mut t = Tokens::get(cx).clone();
    let sync = strip.sync.map(|sync| host_sync(sync, &t, cx));
    if sync.is_some() {
        // Where the chat is leaves the eye to where it is going.
        const DIMMED: f32 = 0.4;
        t.text_secondary = t.text_secondary.opacity(DIMMED);
        t.text_tertiary = t.text_tertiary.opacity(DIMMED);
        t.live = t.live.opacity(DIMMED);
    }
    let ink = if strip.fresh {
        t.text_secondary
    } else {
        t.text_tertiary
    };
    let place = |icon: Icon, mark: Hsla, name: Option<SharedString>, opens: bool| {
        div()
            .h(px(24.))
            .min_w_0()
            .max_w(px(240.))
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .text_size(theme::ui_text(TEXT_XS))
            .child(ui::icon(icon, 12.).flex_none().text_color(mark))
            .children(name.map(|name| {
                div()
                    .min_w_0()
                    .truncate()
                    .line_height(gpui_kit::relative(1.5))
                    .child(name)
            }))
            .when(opens, |place| {
                place.child(ui::icon(Icon::ChevronDown, 10.).text_color(t.text_tertiary))
            })
    };
    let opener = |id: &'static str, label: &'static str| {
        BaseButton::new(id)
            .accessibility_label(label)
            .min_w_0()
            .text_color(ink)
            .hover(move |style| style.text_color(t.text_primary))
    };
    let host = strip.names_host.then(|| {
        let mark = match strip.host {
            Some(_) => t.host,
            None => t.text_tertiary,
        };
        let here = strip.host.is_none();
        let name = strip.host.unwrap_or_else(|| t!("This host").into());
        let about = name.clone();
        // This host's icon says enough where the branch needs the room.
        let name = (!(short && here)).then_some(name);
        let icon = crate::hosts::host_icon(strip.host_kind);
        match strip.hosts {
            Some(menu) => menu(
                opener("composer-host", t!("Host"))
                    .when(name.is_none(), |host| host.tooltip(ui::tooltip(about)))
                    .child(place(icon, mark, name, true)),
            )
            .into_any_element(),
            None => place(icon, mark, name.clone(), false)
                .id("composer-host")
                .text_color(ink)
                .when(name.is_none(), |host| host.tooltip(ui::tooltip(about)))
                .into_any_element(),
        }
    });
    let project = strip.project.map(|name| match strip.moves {
        Some(menu) => menu(
            opener("composer-project", t!("Project"))
                .tooltip(ui::tooltip(strip.path))
                .child(place(Icon::Folder, t.live, Some(name), true)),
        )
        .into_any_element(),
        None => place(Icon::Folder, t.live, Some(name), false)
            .id("composer-project")
            .text_color(ink)
            .tooltip(ui::tooltip(strip.path))
            .into_any_element(),
    });
    let branch = strip.branch.map(|(name, about)| {
        div()
            .id("composer-branch")
            .h(px(24.))
            .min_w_0()
            .max_w(px(200.))
            .flex_shrink(100.)
            .flex()
            .items_center()
            .gap(px(5.))
            .text_color(t.text_tertiary)
            .hover(move |style| style.text_color(t.text_primary))
            .tooltip(ui::tooltip(about))
            .child(
                ui::icon(Icon::Git, 11.)
                    .flex_none()
                    .text_color(t.text_tertiary),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_family(theme::mono_font())
                    .text_size(theme::ui_text(TEXT_3XS_H))
                    .line_height(gpui_kit::relative(1.5))
                    .child(name),
            )
            .into_any_element()
    });
    // A menu's own frame keeps its full width, so each name sits in one that may shrink.
    let shrinks = |part: AnyElement| div().min_w_0().child(part);
    // The branch gives up its room well before any other name does.
    let branch = branch.map(|part| shrinks(part).flex_shrink(100.));
    let places = [sync.or(host), project].into_iter().flatten().map(shrinks);
    let places = places.chain(branch).enumerate().flat_map(|(at, part)| {
        let slash = (at > 0).then(|| slash(&t).mx(SPACE_1H).into_any_element());
        slash.into_iter().chain([part.into_any_element()])
    });
    let marks = [strip.worktree, strip.pull].into_iter().flatten();
    let picked = strip.account.is_some().then_some(strip.picked).flatten();
    let smart = picked.map(|why| {
        div()
            .id("composer-smart-pick")
            .child(ui::caps(t!("Smart pick"), cx))
            .tooltip(ui::tooltip(why))
            .into_any_element()
    });
    let counts = [strip.team, strip.listening, smart].into_iter().flatten();
    // One flat row, so every name on it shortens against all the others.
    div()
        .w_full()
        .when(!full_width, |line| line.max_w(super::column::composer(cx)))
        .min_w_0()
        .pt(SPACE_1H)
        // Under the + and the send button, whose edges stand in from the box's.
        .pl(px(19.))
        .pr(SPACE_3)
        .flex()
        .items_center()
        .children(places)
        .children(marks.map(|mark| div().flex_none().ml(SPACE_4).child(mark)))
        .child(div().flex_1())
        .children(counts.map(|count| div().flex_none().ml(SPACE_4).child(count)))
        .children(strip.account.map(|account| shrinks(account).ml(SPACE_4)))
        .on_children_prepainted(|bounds, _, cx| {
            let strip = bounds.iter().map(|part| f32::from(part.size.width)).sum();
            Drawn::keep(cx, |drawn| Drawn { strip, ..drawn });
        })
}

/// The host chip while the chat's project goes to another host: that host, a bar that slides
/// for as long as the copy takes, and a way to stay; then that the host is ready.
fn host_sync(sync: HostSync, t: &Tokens, cx: &App) -> AnyElement {
    let chip = div()
        .h(px(24.))
        .min_w_0()
        .flex()
        .items_center()
        .gap(SPACE_1H);
    let words = |said: String, ink: Hsla| {
        ui::text(said, TEXT_XS, FontWeight::NORMAL)
            .min_w_0()
            .truncate()
            .text_color(ink)
    };
    if sync.ready {
        return chip
            .child(ui::icon(Icon::Check, 12.).flex_none().text_color(t.live))
            .child(words(
                t!("Ready on {host}", host = sync.host),
                t.text_secondary,
            ))
            .into_any_element();
    }
    let cancel = sync.cancel;
    chip.child(
        ui::icon(crate::hosts::host_icon(sync.host_kind), 12.)
            .flex_none()
            .text_color(t.host),
    )
    .child(words(sync.host.to_string(), t.text_secondary).max_w(px(140.)))
    .child(ui::sign_in::sliding_bar("composer-host-sync", 44., cx))
    .child(words(t!("Syncing workspace…").to_owned(), t.text_tertiary))
    .child(
        ui::sign_in::link("composer-host-sync-cancel", t!("Cancel"), cx)
            .flex_none()
            .ml(SPACE_1)
            .clicks(move |_, window, cx| cancel(window, cx)),
    )
    .into_any_element()
}

/// The thin slash between the host, project and branch in the line under the box.
fn slash(t: &Tokens) -> impl IntoElement + Styled {
    ui::text("/", TEXT_SM, FontWeight::NORMAL)
        .flex_none()
        .text_color(t.border_strong)
}

/// The widths the composer and what the context line under it holds were last drawn at, which
/// the shot example reports.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Drawn {
    pub strip: f32,
    pub composer: f32,
}

impl gpui_kit::Global for Drawn {}

impl Drawn {
    /// Sets the widths only when they changed, as setting a global wakes whatever watches it.
    fn keep(cx: &mut App, next: impl FnOnce(Drawn) -> Drawn) {
        let drawn = cx.try_global::<Drawn>().copied().unwrap_or_default();
        let next = next(drawn);
        if next != drawn {
            cx.set_global(next);
        }
    }
}

/// The + at the start of the bar: a menu of what can go with the message, or straight to the
/// system's picker where there is no Stash. New Stash items show as a count on it.
fn add_button(
    on_add: Act,
    folders: bool,
    stash: Option<(usize, bool, Act)>,
    thin: bool,
) -> AnyElement {
    let Some((fresh, open, toggle)) = stash else {
        return IconButton::new("composer-attach", Icon::Plus, t!("Add files"))
            .glyph(17.)
            .width(31.)
            .quiet(!thin)
            .on_click(move |_, window, cx| on_add(window, cx))
            .into_any_element();
    };
    let button = AddButton {
        button: IconButton::new("composer-attach", Icon::Plus, t!("Add"))
            .glyph(17.)
            .width(31.)
            .quiet(!thin)
            .pressed(open),
        fresh: if open { 0 } else { fresh },
    };
    let menu = ui::menu_button(
        "composer-add",
        Anchor::BottomLeft,
        button,
        move |popup, _, cx| {
            let (on_add, toggle) = (on_add.clone(), toggle.clone());
            let (label, icon) = if folders {
                (t!("Choose files or folder"), Icon::Folder)
            } else {
                (t!("Choose files"), Icon::File)
            };
            popup
                .min_w(px(232.))
                .item(
                    ui::MenuRow::new(label)
                        .icon(icon)
                        .item(cx)
                        .on_click(move |_, window, cx| on_add(window, cx)),
                )
                .item(
                    ui::MenuRow::new(t!("Stash"))
                        .icon(Icon::Stash)
                        .hint("&")
                        .when(fresh > 0, |row| {
                            row.tail(move |cx| fresh_count(fresh, 16., cx))
                        })
                        .item(cx)
                        .on_click(move |_, window, cx| toggle(window, cx)),
                )
        },
    );
    div().flex_none().child(menu).into_any_element()
}

/// The + with the count of new Stash items, which moves to the menu's Stash row while that is open.
#[derive(IntoElement)]
struct AddButton {
    button: IconButton,
    fresh: usize,
}

impl Selectable for AddButton {
    fn selected(mut self, selected: bool) -> Self {
        self.button = self.button.selected(selected);
        if selected {
            self.fresh = 0;
        }
        self
    }

    fn is_selected(&self) -> bool {
        self.button.is_selected()
    }
}

impl RenderOnce for AddButton {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .relative()
            .child(self.button)
            .when(self.fresh > 0, |add| {
                add.child(
                    div()
                        .absolute()
                        .top(px(-1.))
                        .right(px(-2.))
                        .child(fresh_count(self.fresh, 14., cx)),
                )
            })
    }
}

/// How many Stash items are new, in an accent pill.
fn fresh_count(fresh: usize, tall: f32, cx: &App) -> gpui_kit::Div {
    let t = Tokens::get(cx);
    div()
        .h(px(tall))
        .min_w(px(tall))
        .px(px(4.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(t.accent)
        .text_size(theme::ui_text(tall * 0.66))
        .line_height(gpui_kit::relative(1.))
        .font_weight(FontWeight::BOLD)
        .font_features(theme::tabular())
        .text_color(t.on_accent)
        .child(fresh.to_string())
}

/// How much of the bar fits at the composer's width. The model's name shortens first; past
/// that the effort loses its name, then YOLO, then the model's name goes.
/// The widths are for a bar holding every control: the +, the mode, the meter and the mic.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Room {
    Bare,
    Tight,
    Compact,
    Full,
}

impl Room {
    /// The room at a composer drawn `width` wide, or all of it before it is first drawn.
    fn of(width: f32) -> Self {
        match width {
            w if w == 0. || w >= 475. => Room::Full,
            w if w >= 430. => Room::Compact,
            w if w >= 390. => Room::Tight,
            _ => Room::Bare,
        }
    }
}

fn snapshot_button(take: Act, cx: &App) -> IconButton {
    let keys = crate::keymap::hint_named(crate::snapshot::COMMAND, cx)
        .map_or_else(String::new, |keys| format!(" {keys}"));
    let label = match crate::snapshot::last_app() {
        Some(app) => format!("{}{keys}", t!("SnapShot {app}'s window", app = app)),
        None => format!(
            "{}{keys}",
            t!("SnapShot the window you were in before Sikemux")
        ),
    };
    IconButton::new("composer-snapshot", Icon::Camera, label)
        .glyph(16.)
        .width(31.)
        .on_click(move |_, window, cx| take(window, cx))
}

/// The room left for the bar's own controls at a composer `width` wide, and whether a control
/// at its end keeps its words; a control that has dropped them still takes its share of the bar.
/// `crowd` is how much more the bar holds than the full set `Room` is measured for.
fn shape(width: f32, aside: Option<AsideRoom>, crowd: f32) -> (Room, bool) {
    let labelled = width == 0. || aside.is_none_or(|aside| width >= aside.labelled_from);
    let taken = aside.filter(|_| !labelled).map_or(0., |aside| aside.bare);
    let room = if width == 0. {
        Room::Full
    } else {
        Room::of(width - taken - crowd)
    };
    (room, labelled)
}

/// Whether the line under a composer `width` wide leaves out what it can do without. A new
/// chat's line also holds its project and the worktree switch, so it runs out of room sooner.
fn shortens(width: f32, fresh: bool) -> bool {
    width > 0. && width < if fresh { 520. } else { 420. }
}

/// What one control at its smallest takes from the bar, with the gap after it.
const CONTROL: f32 = 36.;

/// SAFE, AUTO or YOLO: whether the agent asks before it acts, has its own reviewer ask only
/// what is risky, or never asks, opening a menu of the modes it has. YOLO's letters run through
/// the rainbow the app paints it with.
fn mode_chip(modes: Modes, settable: bool, agent: &str, room: Room, cx: &App) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let mode = modes.current;
    let on = mode == PermissionMode::Bypass;
    let working = modes.work.as_ref().and_then(|(picker, _)| {
        let first = picker.choices.first()?;
        (first.value != picker.current).then(|| chosen(picker, ""))
    });
    let about = match mode {
        PermissionMode::Bypass => t!(
            "YOLO mode on — {agent} runs without approvals.",
            agent = agent
        ),
        PermissionMode::Auto => t!(
            "Auto mode — {agent}'s reviewer approves safe actions and asks you the rest.",
            agent = agent
        ),
        PermissionMode::WorkspaceWrite => {
            t!("Safe mode — {agent} asks before it acts.", agent = agent)
        }
    };
    let chip = BaseButton::new("composer-yolo")
        .accessibility_label(mode_word(mode))
        .selected(on)
        .disabled(!settable)
        .h(px(31.))
        .px(px(if room >= Room::Compact { 11. } else { 9.5 }))
        .flex()
        .items_center()
        .gap(px(5.))
        .rounded_full()
        .when(!settable, |chip| chip.opacity(0.42))
        .when(settable, |chip| {
            chip.cursor_pointer().hover(move |style| {
                style.bg(Hsla {
                    a: 0.07,
                    ..t.text_primary
                })
            })
        })
        .tooltip(ui::tooltip(about))
        .child(ui::icon(mode_icon(mode), 12.).text_color(match mode {
            PermissionMode::WorkspaceWrite => t.text_tertiary,
            _ => t.accent,
        }))
        .when(room >= Room::Compact, |chip| {
            chip.child(match on {
                true => ui::yolo::wordmark(10.5, &t).into_any_element(),
                false => ui::text(mode_word(mode), TEXT_3XS_H, FontWeight::SEMIBOLD)
                    .letter_spacing(0.08)
                    .text_color(match mode {
                        PermissionMode::Auto => t.text_secondary,
                        _ => t.text_tertiary,
                    })
                    .into_any_element(),
            })
            .children(working.map(|work| {
                ui::text(work.to_uppercase(), TEXT_3XS_H, FontWeight::SEMIBOLD)
                    .letter_spacing(0.08)
                    .text_color(t.accent)
            }))
        });
    if !settable {
        return chip.into_any_element();
    }
    let Modes {
        offered,
        pick,
        work,
        ..
    } = modes;
    ui::menu_button(
        "composer-mode",
        Anchor::BottomLeft,
        chip,
        move |mut popup, _, cx| {
            let yolo_keys = crate::keymap::hint(actions::ToggleYolo::ID, cx);
            for &choice in &offered {
                let pick = pick.clone();
                let t = Tokens::get(cx).clone();
                popup = popup.item(
                    ui::MenuRow::new(mode_label(choice))
                        .icon(mode_icon(choice))
                        .tiled()
                        .about(mode_about(choice))
                        .when(choice == PermissionMode::Bypass, |row| {
                            row.title(move || ui::yolo::wordmark(11., &t))
                        })
                        .when_some(
                            yolo_keys
                                .clone()
                                .filter(|_| choice == PermissionMode::Bypass),
                            |row, keys| row.hint(keys),
                        )
                        .chosen(choice == mode)
                        .item(cx)
                        .on_click(move |_, window, cx| pick(choice, window, cx)),
                );
            }
            if let Some((picker, pick)) = &work {
                popup = popup.separator();
                for choice in &picker.choices {
                    let (pick, id, value) = (pick.clone(), picker.id.clone(), choice.value.clone());
                    popup = popup.item(
                        ui::MenuRow::new(choice.label.clone())
                            .when_some(choice.description.clone(), |row, about| row.about(about))
                            .chosen(choice.value == picker.current)
                            .item(cx)
                            .on_click(move |_, window, cx| pick(&id, &value, window, cx)),
                    );
                }
            }
            popup
        },
    )
    .into_any_element()
}

fn mode_word(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Bypass => "YOLO",
        PermissionMode::Auto => t!("AUTO"),
        PermissionMode::WorkspaceWrite => t!("SAFE"),
    }
}

fn mode_label(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Bypass => "YOLO",
        PermissionMode::Auto => t!("Auto"),
        PermissionMode::WorkspaceWrite => t!("Safe"),
    }
}

fn mode_about(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Bypass => t!("Never asks"),
        PermissionMode::Auto => t!("Asks only what's risky"),
        PermissionMode::WorkspaceWrite => t!("Asks before it acts"),
    }
}

fn mode_icon(mode: PermissionMode) -> Icon {
    match mode {
        PermissionMode::Bypass => Icon::BoltFill,
        PermissionMode::Auto => Icon::ShieldBolt,
        PermissionMode::WorkspaceWrite => Icon::Shield,
    }
}

/// What a choice is called, as its picker's trigger shows it.
pub(crate) fn chosen(picker: &ConfigPicker, name: &str) -> String {
    let label = picker
        .choices
        .iter()
        .find(|choice| choice.value == picker.current)
        .map_or_else(|| picker.current.clone(), |choice| choice.label.clone());
    if label.is_empty() {
        name.split(' ').next_back().unwrap_or(name).to_owned()
    } else {
        label
    }
}

/// The button a picker opens from: the agent's mark beside the first, the choice, a chevron.
fn picker_trigger(
    id: &str,
    face: Face,
    name: &'static str,
    enabled: bool,
    room: Room,
    cx: &App,
) -> BaseButton {
    let t = Tokens::get(cx).clone();
    let trigger = BaseButton::new(SharedString::from(format!("picker-{id}")))
        .accessibility_label(name)
        .disabled(!enabled)
        .when(enabled, |trigger| {
            trigger.cursor_pointer().hover(move |style| {
                style.bg(Hsla {
                    a: 0.07,
                    ..t.text_primary
                })
            })
        });
    picker_face(trigger, face, enabled, room, cx)
}

/// What a picker's trigger shows: the choice, the agent's mark on the first, and the effort
/// on the model's.
struct Face<'a> {
    label: String,
    provider: Option<&'a str>,
    effort: Option<String>,
}

/// How a picker's trigger looks, on whichever button opens it: the agent's mark when it is
/// the first, what is chosen, the effort after its gauge when it has one, and a chevron.
fn picker_face<E: Styled + ParentElement + IntoElement>(
    trigger: E,
    Face {
        label,
        provider,
        effort,
    }: Face,
    enabled: bool,
    room: Room,
    cx: &App,
) -> E {
    let t = Tokens::get(cx).clone();
    let first = provider.is_some();
    let named = match room {
        Room::Full => true,
        Room::Compact | Room::Tight => first,
        Room::Bare => false,
    };
    trigger
        .h(px(31.))
        .px(px(if named { 11. } else { 9.5 }))
        .max_w(px(if effort.is_some() { 300. } else { 220. }))
        .when(first, |trigger| trigger.min_w_0())
        .when(!first, |trigger| trigger.flex_none())
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .rounded_full()
        .text_size(crate::theme::ui_text(TEXT_2XS))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if first {
            t.text_secondary
        } else {
            t.text_tertiary
        })
        .when(!enabled, |trigger| trigger.opacity(0.45))
        .child(match provider {
            Some(provider) => ui::mark(provider, 17., cx),
            None => ui::icon(Icon::Gauge, 14.)
                .text_color(t.text_tertiary)
                .into_any_element(),
        })
        .when(named, |trigger| {
            trigger.child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(label),
            )
        })
        .when_some(effort.filter(|_| room > Room::Bare), |trigger, effort| {
            trigger
                .child(div().flex_none().text_color(t.text_tertiary).child("·"))
                .child(
                    ui::icon(Icon::Gauge, 13.)
                        .flex_none()
                        .text_color(t.text_tertiary),
                )
                .when(room == Room::Full, |trigger| {
                    trigger.child(
                        div()
                            .flex_none()
                            .whitespace_nowrap()
                            .text_color(t.text_tertiary)
                            .child(effort),
                    )
                })
        })
        .child(
            div().opacity(0.6).child(
                ui::icon(Icon::Chevron, 10.)
                    .with_transformation(Transformation::rotate(radians(FRAC_PI_2)))
                    .text_color(t.text_tertiary),
            ),
        )
}

fn picker(
    picker: ConfigPicker,
    name: &'static str,
    provider: Option<&str>,
    settable: bool,
    pick: Pick,
    room: Room,
    cx: &App,
) -> impl IntoElement {
    let first = provider.is_some();
    let label = chosen(&picker, name);
    let enabled = settable && !picker.choices.is_empty();
    if !enabled {
        let face = Face {
            label,
            provider,
            effort: None,
        };
        return picker_trigger(&picker.id, face, name, enabled, room, cx).into_any_element();
    }
    let ConfigPicker {
        id,
        current,
        choices,
    } = picker;
    let trigger = KitButton::new(SharedString::from(format!("picker-{id}")))
        .ghost()
        .compact()
        .accessibility_label(name);
    let face = Face {
        label,
        provider,
        effort: None,
    };
    picker_face(trigger, face, enabled, room, cx)
        .dropdown_menu_with_anchor(
            if first {
                Anchor::BottomLeft
            } else {
                Anchor::BottomRight
            },
            ui::menu(move |mut popup, _, cx| {
                for choice in &choices {
                    let (pick, id, value) = (pick.clone(), id.clone(), choice.value.clone());
                    popup = popup.item(
                        ui::MenuRow::new(choice.label.clone())
                            .when(choice.is_default, |row| row.hint(t!("Default")))
                            .item(cx)
                            .checked(choice.value == current)
                            .on_click(move |_, window, cx| pick(&id, &value, window, cx)),
                    );
                }
                popup
            }),
        )
        .into_any_element()
}

/// How much of the context window the session has used, as a ring.
fn context_meter(
    usage: ContextUsage,
    compactions: Option<Compactions>,
    expired: Option<(ExpiredCache, Summarise)>,
    provider: &str,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let percent = if usage.limit() > 0. {
        (usage.used / usage.limit() * 100.).clamp(0., 100.)
    } else {
        0.
    };
    let signal = match percent {
        p if p >= 90. => t.danger,
        p if p >= 70. => t.warn,
        _ if crate::reads::Catalog::global(cx)
            .kind(provider)
            .is_some_and(|agent| agent.usage) =>
        {
            theme::brand(provider, cx)
        }
        _ => t.accent,
    };
    let percent_ink = if percent >= 70. {
        signal
    } else {
        t.text_primary
    };
    let summarising = expired.as_ref().filter(|(expired, _)| expired.summarise);
    let ring_ink = if summarising.is_some() {
        t.accent
    } else {
        signal
    };
    let count = summarising.map(|(expired, _)| expired.tokens);
    let compactions_shown = compactions.as_ref().map(|compactions| compactions.count);
    let card = Rc::new({
        let expired = expired.clone();
        move |interactive: bool, cx: &App| {
            context_card(
                usage.clone(),
                compactions.clone(),
                expired.as_ref().map(|(expired, summarise)| {
                    (expired.clone(), interactive.then(|| summarise.clone()))
                }),
                percent,
                signal,
                percent_ink,
                cx,
            )
        }
    });
    let width = if expired.is_some() { 320. } else { 236. };
    let tip = card.clone();
    let meter = move |open: bool| {
        let hover = Hsla {
            a: 0.07,
            ..t.text_primary
        };
        let tip = tip.clone();
        let ring = match compactions_shown.as_ref() {
            None => ui::ring(Some((percent, ring_ink)), 14., 1.9, t.line).into_any_element(),
            Some(count) => counted_ring(percent, ring_ink, *count, &t),
        };
        let count = count.map(|tokens| {
            ui::text(
                crate::ui::numbers::compact(tokens as f64),
                TEXT_2XS_H,
                FontWeight::MEDIUM,
            )
            .font_features(theme::tabular())
            .text_color(t.accent)
        });
        div()
            .id("context-meter")
            .h(px(31.))
            .min_w(px(31.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .gap(SPACE_1H)
            .px(if count.is_some() { SPACE_2 } else { px(0.) })
            .rounded_full()
            .when(open, |meter| meter.bg(hover))
            .hover(move |style| style.bg(hover))
            .when(!open, |meter| {
                meter.tooltip(ui::card_tooltip(width, move |cx| tip(false, cx)))
            })
            .child(ring)
            .children(count)
    };
    if expired.is_none() {
        return meter(false).into_any_element();
    }
    let t = Tokens::get(cx).clone();
    Popover::new("context-meter-card")
        .anchor(Anchor::BottomLeft)
        .offset(SPACE_1H)
        .trigger_with(move |open, _, _| meter(open).cursor_pointer().into_any_element())
        .content(move |_, _, cx| {
            div()
                .w(px(width))
                .px(SPACE_3)
                .pt(SPACE_2H)
                .pb(px(11.))
                .rounded(radius_3())
                .bg(t.surface_overlay)
                .backdrop_blur(px(20.))
                .border(crate::theme::border())
                .border_color(t.border)
                .shadow(t.shadow_float())
                .text_color(t.text_primary)
                .child(card(true, cx))
                .into_any_element()
        })
        .into_any_element()
}

/// The context ring grown to hold how often the conversation was compacted.
fn counted_ring(percent: f64, signal: Hsla, count: u32, t: &Tokens) -> AnyElement {
    // Odd so the ring and a figure, whose height is odd at these sizes, share a pixel centre.
    const DIAMETER: f32 = 19.;
    let size = if count < 10 { 10. } else { 8.5 };
    div()
        .relative()
        .size(px(DIAMETER))
        .child(div().absolute().inset_0().child(ui::ring(
            Some((percent, signal)),
            DIAMETER,
            2.,
            t.line,
        )))
        .child(
            ui::text(count.to_string(), size, FontWeight::SEMIBOLD)
                .w_full()
                .line_height(px(DIAMETER))
                .text_center()
                .text_color(t.text_primary),
        )
        .into_any_element()
}

const CONTEXT_SEGMENTS: usize = 24;

/// The context meter's tooltip: the share used as a row of segments, then tokens, compactions
/// and cost.
fn context_card(
    usage: ContextUsage,
    compactions: Option<Compactions>,
    expired: Option<(ExpiredCache, Option<Summarise>)>,
    percent: f64,
    signal: Hsla,
    percent_ink: Hsla,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let lit = (percent / 100. * CONTEXT_SEGMENTS as f64).round() as usize;
    let unlit = Hsla {
        a: 0.07,
        ..t.text_primary
    };
    let row = |label: &str, value: AnyElement| {
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                ui::text(label.to_owned(), TEXT_2XS_H, FontWeight::NORMAL)
                    .text_color(t.text_tertiary),
            )
            .child(value)
    };
    let tokens = div()
        .flex()
        .gap(px(3.))
        .font_features(theme::tabular())
        .child(
            ui::text(
                crate::ui::numbers::compact(usage.used),
                TEXT_2XS_H,
                FontWeight::NORMAL,
            )
            .text_color(t.text_primary),
        )
        .child(
            ui::text(
                format!("/ {}", crate::ui::numbers::compact(usage.limit())),
                TEXT_2XS_H,
                FontWeight::NORMAL,
            )
            .text_color(t.text_tertiary),
        );
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    ui::text(
                        if usage.compact_at.is_some() {
                            t!("Until compaction")
                        } else {
                            t!("Context window")
                        },
                        TEXT_XS,
                        FontWeight::NORMAL,
                    )
                    .text_color(t.text_secondary),
                )
                .child(
                    ui::text(
                        format!("{}%", percent.round()),
                        TEXT_XS,
                        FontWeight::SEMIBOLD,
                    )
                    .font_features(theme::tabular())
                    .text_color(percent_ink),
                ),
        )
        .child(div().mt(px(9.)).mb(SPACE_2).flex().gap(SPACE_0).children(
            (0..CONTEXT_SEGMENTS).map(|segment| {
                div()
                    .flex_1()
                    .h(px(10.))
                    .rounded(px(1.5))
                    .bg(if segment < lit { signal } else { unlit })
            }),
        ))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(row(t!("Tokens"), tokens.into_any_element()))
                .children(usage.compact_at.map(|_| {
                    row(
                        t!("Model window"),
                        ui::text(
                            crate::ui::numbers::compact(usage.size),
                            TEXT_2XS_H,
                            FontWeight::NORMAL,
                        )
                        .font_features(theme::tabular())
                        .text_color(t.text_tertiary)
                        .into_any_element(),
                    )
                }))
                .children(compactions.map(|compactions| {
                    let ink = match compactions.count {
                        10.. => t.danger,
                        5.. => t.warn,
                        _ => t.text_primary,
                    };
                    let times = match compactions.count {
                        1 => t!("Once").to_owned(),
                        count => t!("{count} times", count = count),
                    };
                    row(
                        t!("Compacted"),
                        ui::text(
                            format!("{times} · {}", ui::time::ago(compactions.last_at)),
                            TEXT_2XS_H,
                            FontWeight::NORMAL,
                        )
                        .font_features(theme::tabular())
                        .text_color(ink)
                        .into_any_element(),
                    )
                }))
                .children(usage.cost.map(|cost| {
                    row(
                        t!("Session cost"),
                        ui::text(
                            crate::ui::numbers::money(cost.amount),
                            TEXT_2XS_H,
                            FontWeight::NORMAL,
                        )
                        .font_features(theme::tabular())
                        .text_color(t.text_primary)
                        .into_any_element(),
                    )
                })),
        )
        .children(expired.map(|(expired, summarise)| expired_section(expired, summarise, cx)))
        .into_any_element()
}

/// Under the meter's numbers, once the prompt cache has expired: what the next message costs,
/// and the switch that summarises the chat before it. Hovered, the switch only shows.
fn expired_section(expired: ExpiredCache, summarise: Option<Summarise>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let tokens = crate::ui::numbers::compact(expired.tokens as f64);
    let switch = Switch::new("context-summarise")
        .checked(expired.summarise)
        .when_some(summarise, |switch, summarise| {
            switch.on_change(move |on: &bool, window: &mut Window, cx: &mut App| {
                summarise(*on, window, cx)
            })
        });
    div()
        .flex()
        .flex_col()
        .child(div().mx(-SPACE_3).my(SPACE_3).h(px(1.)).bg(t.border))
        .child(
            ui::text(
                t!(
                    "Cache expired {ago} · your next message re-reads all {tokens} tokens",
                    ago = ui::time::ago(expired.at),
                    tokens = tokens
                ),
                TEXT_2XS_H,
                FontWeight::NORMAL,
            )
            .whitespace_normal()
            .line_height(px(16.))
            .text_color(t.text_secondary),
        )
        .child(
            div()
                .mt(SPACE_2H)
                .flex()
                .items_center()
                .justify_between()
                .gap(SPACE_3)
                .child(
                    ui::text(
                        t!("Summarise the chat before your next message"),
                        TEXT_2XS_H,
                        FontWeight::NORMAL,
                    )
                    .text_color(t.text_primary),
                )
                .child(div().flex_none().child(switch)),
        )
        .into_any_element()
}

/// How the composer's edge changes colour as it takes and loses the keys.
const FOCUS_EDGE: Ease = Ease::new(140, Curve::OUT);

/// How the send button's new mark turns in.
const SEND_TURN: Ease = Ease::new(150, Curve::OUT);

/// Send, or while a turn runs and nothing is written, Stop. While a turn runs, `steers` tells
/// whether sending steers into it. `job` runs from 0 (send) to 1 (stop): when the button
/// changes job, its new mark turns in. With `by_mouse` it takes no focus, so Tab never reaches
/// it, and a click that came from a key sends nothing.
pub(crate) fn send(
    stopping: bool,
    drafted: bool,
    steers: Option<bool>,
    (on_send, by_mouse): (Act, bool),
    on_stop: Act,
    job: f32,
    cx: &App,
) -> impl IntoElement {
    let t = Tokens::get(cx).clone();
    let (mark, turned, from) = match stopping {
        true => (ui::icon(Icon::Stop, 18.), job, -FRAC_PI_2),
        false => (ui::icon(Icon::ArrowUp, 15.), 1. - job, FRAC_PI_2),
    };
    let mark = mark
        .text_color(t.surface_sunken)
        .opacity(turned)
        .with_transformation(
            Transformation::rotate(radians(from * (1. - turned)))
                .with_scaling(size(0.5 + 0.5 * turned, 0.5 + 0.5 * turned)),
        );
    let about = steers.filter(|_| !stopping).map(|steers| {
        if steers {
            t!("Steers into this turn — ⌘↵ queues behind it")
        } else {
            t!("Queues behind this turn — ⌘↵ steers into it")
        }
    });
    BaseButton::new("composer-send")
        .accessibility_label(if stopping {
            t!("Stop agent")
        } else {
            t!("Send message")
        })
        .disabled(!stopping && !drafted)
        .ml(px(3.))
        .size(px(30.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme::radius_2())
        .bg(t.text_primary)
        .when(!stopping && !drafted, |button| button.opacity(0.28))
        .when_some(about, |button, about| button.tooltip(ui::tooltip(about)))
        .when(by_mouse, |button| button.focusable(false).tab_stop(false))
        .on_click(move |event, window, cx| {
            if stopping {
                on_stop(window, cx)
            } else if !(by_mouse && matches!(event, ClickEvent::Keyboard(_))) {
                on_send(window, cx)
            }
        })
        .child(mark)
}

/// `Ask in chat`, which leaves the ask open, then the filled `Answer`, which settles it.
fn answer_buttons(ask_in_chat: Option<Act>, on_answer: Act, cx: &App) -> impl IntoElement {
    let t = Tokens::get(cx);
    let ink = t.surface_sunken;
    div()
        .ml(px(3.))
        .flex_none()
        .flex()
        .items_center()
        .gap(theme::SPACE_1H)
        .children(ask_in_chat.map(|ask| {
            ui::Button::new(
                "composer-ask-in-chat",
                t!("Ask in chat"),
                ui::Variant::Outline,
            )
            .sized(30., 10., 12.5)
            .on_click(move |_, window, cx| ask(window, cx))
        }))
        .child(
            BaseButton::new("composer-answer")
                .h(px(30.))
                .pl(px(11.))
                .pr(px(9.))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(5.))
                .rounded(theme::radius_2())
                .bg(t.text_primary)
                .text_size(theme::ui_text(12.5))
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(ink)
                .hover(|style| style.opacity(0.9))
                .on_click(move |_, window, cx| on_answer(window, cx))
                .child(t!("Answer"))
                .child(ui::icon(Icon::ArrowUp, 14.).text_color(ink)),
        )
}

#[cfg(test)]
#[path = "composer_tests.rs"]
mod tests;
