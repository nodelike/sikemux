//! What an agent's tile does for itself: its install, the sign-in after it, and how each ended.

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, relative, size, AnyElement, App, Context, Entity, EntityId, Focusable,
    InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels, SharedString, Size,
    StatefulInteractiveElement, Styled, Subscription, Window,
};
use sikemux_view::agent_accounts::{by_hand, CliStatus as AgentStatus};
use sikemux_wire::protocol::SessionId;

use super::layout::Room;
use super::nav::{found_agent, keep_press};
use super::{redraw, welcome_in, welcome_of, Stage};
use crate::accounts::{self, SignIn};
use crate::agents::setup::{self, Doing, Found};
use crate::hosts::Place;
use crate::theme::{self, radius_2, Tokens};
use crate::ui::{self, Clicks};
use crate::workbench::Workbench;

/// A sign-in on a page in the browser.
pub(super) struct Page {
    kind: String,
    /// The account it signs in.
    id: String,
    stands: Stands,
}

#[derive(Clone, Copy, PartialEq)]
enum Stands {
    Open,
    /// Signed in; the agents have been read this many times, and the next read shows it.
    Settling(u64),
    /// The page finished and the agent still reads as signed out.
    Unfinished,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Going {
    Installing,
    /// Signing in on a page in the browser.
    OnPage,
    /// Signing in by answering the agent's questions in its terminal.
    Asking,
}

/// What the tiles keep while one of them works.
#[derive(Default)]
pub(super) struct Work {
    page: Option<Page>,
    /// The agent whose output is open under its row.
    pub(super) details: Option<String>,
    /// The sign-in terminal that was given the keys, which happens once.
    asked: Option<SessionId>,
    code: Option<(EntityId, Subscription)>,
}

/// The agent being set up, and how.
pub(super) fn going(bench: &Workbench) -> Option<(&str, Going)> {
    let page = welcome_in(bench).and_then(|welcome| welcome.work.page.as_ref());
    if let Some(page) = page.filter(|page| match page.stands {
        Stands::Open => matches!(page_state(bench, page), Some(SignIn::Waiting { .. })),
        Stands::Settling(_) => true,
        Stands::Unfinished => false,
    }) {
        return Some((&page.kind, Going::OnPage));
    }
    let setup = &bench.agent_setup;
    let (kind, _, doing) = setup.ran()?;
    let moving_on = setup.wants_sign_in().is_some() || setup.worked().is_some();
    (setup.busy() || moving_on).then_some((
        kind,
        match doing {
            Doing::Installing => Going::Installing,
            Doing::SigningIn => Going::Asking,
        },
    ))
}

pub(super) fn busy(bench: &Workbench) -> bool {
    going(bench).is_some()
}

fn on_agents(bench: &Workbench) -> bool {
    welcome_in(bench).is_some_and(|welcome| welcome.stage == Stage::Agents)
}

fn page_state<'a>(bench: &'a Workbench, page: &Page) -> Option<&'a SignIn> {
    bench.accounts.signing_on(&Place::This, &page.id)
}

/// What `agent` tried last and could not do.
pub(super) fn trouble(bench: &Workbench, agent: &Found) -> Option<Doing> {
    if setup::usable(&agent.status) || going(bench).is_some_and(|(kind, _)| kind == agent.kind) {
        return None;
    }
    let page = welcome_in(bench)
        .and_then(|welcome| welcome.work.page.as_ref())
        .filter(|page| page.kind == agent.kind);
    match page {
        Some(_) => Some(Doing::SigningIn),
        None => bench.agent_setup.failure(&agent.kind),
    }
}

/// Whether signing in follows the install of `agent`.
pub(super) fn signs_in(agent: &Found) -> bool {
    !agent.free_models && (accounts::signs_in_by_page(&agent.kind) || agent.has_login())
}

/// The next step of `agent`: what its button says and the command it runs, when it runs one.
pub(super) fn next(bench: &Workbench, agent: &Found) -> Option<(&'static str, Option<String>)> {
    if on_page(agent) {
        return Some((t!("Sign in"), None));
    }
    setup::next_step(bench, agent)
        .map(|(label, sheet)| (label, Some(sheet.shown_command().to_owned())))
}

fn on_page(agent: &Found) -> bool {
    matches!(agent.status, AgentStatus::SignedOut { .. }) && accounts::signs_in_by_page(&agent.kind)
}

/// Starts the next step of the agent `kind`, one at a time.
pub(super) fn begin(bench: &mut Workbench, kind: &str, cx: &mut Context<Workbench>) {
    if busy(bench) {
        return;
    }
    let Some(agent) = found_agent(bench, kind) else {
        return;
    };
    let by_page = on_page(agent);
    let sheet = setup::next_step(bench, agent).map(|(_, sheet)| sheet);
    bench.agent_setup.drop_finished();
    if let Some(welcome) = welcome_of(bench) {
        welcome.agent = Some(kind.to_owned());
        welcome.work = Work::default();
    }
    if by_page {
        if let Some(id) = accounts::sign_in_by_page(bench, kind, cx) {
            if let Some(welcome) = welcome_of(bench) {
                welcome.work.page = Some(Page {
                    kind: kind.to_owned(),
                    id,
                    stands: Stands::Open,
                });
            }
        }
        redraw(bench, cx);
    } else if let Some(sheet) = sheet {
        setup::run(bench, sheet, cx);
    }
}

/// Stops the step that is running.
pub(super) fn cancel(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let Some((_, going)) = going(bench) else {
        return;
    };
    let page = welcome_of(bench).and_then(|welcome| std::mem::take(&mut welcome.work).page);
    match page {
        Some(page) => accounts::cancel_sign_in_on(bench, &Place::This, &page.id),
        None => setup::close(bench, cx),
    }
    let words = match going {
        Going::Installing => t!("Install cancelled."),
        Going::OnPage | Going::Asking => t!("Sign-in cancelled."),
    };
    bench.notify(crate::toast::info(words), cx);
    redraw(bench, cx);
}

pub(super) fn toggle_details(bench: &mut Workbench, kind: &str, cx: &mut Context<Workbench>) {
    if let Some(welcome) = welcome_of(bench) {
        let open = welcome.work.details.as_deref() == Some(kind);
        welcome.work.details = (!open).then(|| kind.to_owned());
    }
    redraw(bench, cx);
}

/// Opens the field for the code the page showed.
pub(super) fn paste(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    let id = welcome_in(bench)
        .and_then(|welcome| welcome.work.page.as_ref())
        .filter(|page| takes_code(page_state(bench, page)))
        .map(|page| page.id.clone());
    if let Some(id) = id {
        accounts::ask_code_on(bench, &Place::This, &id, window, cx);
    }
}

fn takes_code(state: Option<&SignIn>) -> bool {
    matches!(
        state,
        Some(SignIn::Waiting {
            url: Some(_),
            user_code: None,
            code: None,
            ..
        })
    )
}

fn code_field(bench: &Workbench) -> Option<&Entity<InputState>> {
    let page = welcome_in(bench)?.work.page.as_ref()?;
    match page_state(bench, page)? {
        SignIn::Waiting { code, .. } => code.as_ref(),
        SignIn::Failed(_) => None,
    }
}

/// Whether a tile holds the field for a code, which keeps its buttons beside it on one row.
pub(super) fn asks_code(bench: &Workbench) -> bool {
    code_field(bench).is_some()
}

fn send_code(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let id = welcome_in(bench)
        .and_then(|welcome| welcome.work.page.as_ref())
        .map(|page| page.id.clone());
    if let Some(id) = id {
        accounts::submit_code_on(bench, &Place::This, &id, cx);
    }
}

/// Whether the keys are in the field for the code, which may not be drawn yet.
pub(super) fn holds_keys(bench: &Workbench, window: &Window, cx: &App) -> bool {
    on_agents(bench)
        && code_field(bench).is_some_and(|field| field.read(cx).focus_handle(cx).is_focused(window))
}

/// Moves the running step along: from the install to the sign-in, and from the sign-in to a
/// ready agent, which becomes the one that starts the first chat. It waits while the person is
/// on another page, so nothing opens a browser or takes the keys there.
pub(super) fn follow(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    if !on_agents(bench) {
        return;
    }
    follow_page(bench);
    let ready = bench.agent_setup.worked().or_else(|| {
        let page = welcome_in(bench)?.work.page.as_ref()?;
        (page.stands != Stands::Open).then_some(page.kind.as_str())
    });
    let ready = ready
        .and_then(|kind| found_agent(bench, kind))
        .filter(|agent| setup::usable(&agent.status))
        .map(|agent| agent.kind.clone());
    if let Some(kind) = ready {
        bench.agent_setup.drop_finished();
        if let Some(welcome) = welcome_of(bench) {
            welcome.chosen = Some(kind);
            welcome.work = Work::default();
        }
    }
    let signing_next = (bench.agent_setup.wants_sign_in())
        .and_then(|kind| found_agent(bench, kind))
        .filter(|agent| matches!(agent.status, AgentStatus::SignedOut { .. }))
        .map(|agent| agent.kind.clone());
    if let Some(kind) = signing_next {
        bench.agent_setup.drop_finished();
        cx.defer_in(window, move |bench, _, cx| begin(bench, &kind, cx));
    }
    follow_code(bench, window, cx);
    if let Some((session, focus)) = setup::asking(bench) {
        if let Some(welcome) = welcome_of(bench).filter(|it| it.work.asked != Some(session)) {
            welcome.work.asked = Some(session);
            focus.focus(window, cx);
        }
    }
}

fn follow_page(bench: &mut Workbench) {
    let reads = bench.agent_setup.reads();
    let Some(page) = welcome_in(bench).and_then(|welcome| welcome.work.page.as_ref()) else {
        return;
    };
    let stands = match page.stands {
        Stands::Open if page_state(bench, page).is_none() => Stands::Settling(reads),
        Stands::Settling(since) if reads > since => Stands::Unfinished,
        stands => stands,
    };
    if let Some(page) = welcome_of(bench).and_then(|welcome| welcome.work.page.as_mut()) {
        page.stands = stands;
    }
}

/// Opens the field at once for an agent whose page always ends in a code, and sends it on Return.
fn follow_code(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    let always = welcome_in(bench)
        .and_then(|welcome| welcome.work.page.as_ref())
        .is_some_and(|page| by_hand(&page.kind) && takes_code(page_state(bench, page)));
    if always {
        cx.defer_in(window, paste);
    }
    let Some(field) = code_field(bench).cloned() else {
        return;
    };
    let id = field.entity_id();
    let Some(welcome) = welcome_of(bench) else {
        return;
    };
    if welcome.work.code.as_ref().is_some_and(|(at, _)| *at == id) {
        return;
    }
    let typing = cx.subscribe(&field, |bench, _, event: &InputEvent, cx| {
        if matches!(event, InputEvent::PressEnter { .. }) {
            send_code(bench, cx);
        }
    });
    welcome.work.code = Some((id, typing));
}

fn act(
    id: &'static str,
    label: impl Into<SharedString>,
    room: Room,
    t: &Tokens,
    this: &Entity<Workbench>,
    run: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> AnyElement {
    let this = this.clone();
    let ink = t.text_primary;
    let label = label.into();
    div()
        .id(id)
        .role(gpui_kit::Role::Button)
        .aria_label(label.clone())
        .test_support()
        .flex_none()
        .whitespace_nowrap()
        .cursor_pointer()
        .text_size(theme::ui_text(room.fit(14., 12.)))
        .line_height(relative(1.4))
        .text_color(t.text_secondary)
        .hover(move |words| words.text_color(ink))
        .on_mouse_down(MouseButton::Left, keep_press)
        .clicks(move |_, window, cx| {
            cx.stop_propagation();
            this.update(cx, |bench, cx| run(bench, window, cx))
        })
        .child(label)
        .into_any_element()
}

fn details_link(
    bench: &Workbench,
    kind: &str,
    room: Room,
    t: &Tokens,
    this: &Entity<Workbench>,
) -> AnyElement {
    let open = details_open(bench, kind);
    let label = match open {
        true => t!("Hide details"),
        false => t!("Details"),
    };
    let kind = kind.to_owned();
    act(
        "welcome-details",
        label,
        room,
        t,
        this,
        move |bench, _, cx| toggle_details(bench, &kind, cx),
    )
}

fn details_open(bench: &Workbench, kind: &str) -> bool {
    welcome_in(bench).is_some_and(|welcome| welcome.work.details.as_deref() == Some(kind))
}

/// The words and links in the corner of `agent`'s tile while it works or after it failed.
pub(super) fn controls(
    bench: &Workbench,
    agent: &Found,
    room: Room,
    this: &Entity<Workbench>,
    cx: &App,
) -> Vec<AnyElement> {
    let t = Tokens::get(cx);
    let Some((_, going)) = going(bench).filter(|(kind, _)| *kind == agent.kind) else {
        let told =
            trouble(bench, agent).is_some() || matches!(agent.status, AgentStatus::Broken { .. });
        return told
            .then(|| details_link(bench, &agent.kind, room, t, this))
            .into_iter()
            .collect();
    };
    let mut row = Vec::new();
    match going {
        Going::Installing => row.push(details_link(bench, &agent.kind, room, t, this)),
        Going::OnPage => row.extend(page_controls(bench, room, this, cx)),
        Going::Asking => {}
    }
    let stop = act(
        "welcome-cancel",
        t!("Cancel"),
        room,
        t,
        this,
        |bench, _, cx| cancel(bench, cx),
    );
    row.push(stop);
    row
}

fn page_controls(
    bench: &Workbench,
    room: Room,
    this: &Entity<Workbench>,
    cx: &App,
) -> Vec<AnyElement> {
    let t = Tokens::get(cx);
    let state = welcome_in(bench)
        .and_then(|welcome| welcome.work.page.as_ref())
        .and_then(|page| page_state(bench, page));
    let Some(SignIn::Waiting {
        url: Some(url),
        code,
        user_code,
        ..
    }) = state
    else {
        return Vec::new();
    };
    let mut row = Vec::new();
    if let Some(shown) = user_code.clone() {
        let copied = shown.clone();
        row.push(act(
            "welcome-user-code",
            shown,
            room,
            t,
            this,
            move |bench, _, cx| {
                cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(copied.clone()));
                bench.notify(crate::toast::success(t!("Copied code")), cx);
            },
        ));
    }
    if let Some(field) = code {
        let this = this.clone();
        row.push(
            div()
                .w(px(room.fit(180., 132.)))
                .min_w_0()
                .h(px(room.fit(32., 26.)))
                .px(px(room.fit(10., 8.)))
                .flex()
                .items_center()
                .rounded(radius_2())
                .border(crate::theme::border())
                .border_color(t.line)
                .bg(crate::see_through::field_fill(t))
                .text_size(px(room.fit(13., 12.)))
                .text_color(t.text_primary)
                .on_mouse_down(MouseButton::Left, keep_press)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(field).appearance(false).bordered(false).px_0()),
                )
                .into_any_element(),
        );
        row.push(
            ui::Button::new("welcome-send-code", t!("Send"), ui::Variant::Outline)
                .sized(room.fit(32., 26.), room.fit(12., 8.), room.fit(14., 12.))
                .on_click(move |_, _, cx| this.update(cx, send_code))
                .into_any_element(),
        );
        return row;
    }
    let url = url.clone();
    row.push(act(
        "welcome-open-page",
        t!("Open page"),
        room,
        t,
        this,
        move |_, _, cx| cx.open_url(&url),
    ));
    if user_code.is_none() {
        row.push(act(
            "welcome-paste-code",
            t!("Paste code"),
            room,
            t,
            this,
            paste,
        ));
    }
    row
}

/// The room a step's terminal has under its row.
fn strip_size(room: Room) -> Size<Pixels> {
    size(
        px(room.pane_width() - (room.list_edge() + room.fit(14., 8.)) * 2.),
        px(room.fit(190., 120.)),
    )
}

/// The room a step's terminal gets while the first run is up.
pub fn strip_room(bench: &Workbench, window: &Window) -> Option<Size<Pixels>> {
    super::is_up(bench).then(|| strip_size(Room::of(window)))
}

/// What the strip under `agent`'s row is called, and the words it holds when no terminal ran.
fn strip_words(bench: &Workbench, agent: &Found) -> (String, Option<String>) {
    let label = &agent.label;
    let ran = bench
        .agent_setup
        .ran()
        .filter(|(kind, ..)| *kind == agent.kind);
    if let Some((_, _, doing)) = ran {
        let asking = going(bench) == Some((agent.kind.as_str(), Going::Asking));
        return (
            match doing {
                _ if asking => t!("{agent} asks its sign-in questions here", agent = label),
                Doing::Installing => t!("What {agent}'s installer said", agent = label),
                Doing::SigningIn => t!("What {agent}'s sign-in said", agent = label),
            },
            (!bench.agent_setup.busy())
                .then(|| bench.agent_setup.sheet_state())
                .flatten(),
        );
    }
    let page = welcome_in(bench)
        .and_then(|welcome| welcome.work.page.as_ref())
        .filter(|page| page.kind == agent.kind);
    let still_out = || t!("{label} still reads as signed out.", label = label);
    match (page.map(|page| page_state(bench, page)), &agent.status) {
        (Some(Some(SignIn::Failed(why))), _) => (
            t!("What {agent}'s sign-in said", agent = label),
            Some(why.clone()),
        ),
        (Some(_), AgentStatus::SignedOut { reason }) => (
            t!("What {agent}'s sign-in said", agent = label),
            Some(reason.clone().unwrap_or_else(still_out)),
        ),
        (_, AgentStatus::Broken { reason }) => {
            (t!("What {agent} said", agent = label), Some(reason.clone()))
        }
        _ => (t!("What {agent} said", agent = label), Some(still_out())),
    }
}

/// Whether the strip under `agent`'s row shows.
pub(super) fn strip_open(bench: &Workbench, agent: &Found) -> bool {
    let asking = going(bench) == Some((agent.kind.as_str(), Going::Asking));
    let told = trouble(bench, agent).is_some()
        || matches!(agent.status, AgentStatus::Broken { .. })
        || going(bench) == Some((agent.kind.as_str(), Going::Installing));
    asking || (told && details_open(bench, &agent.kind))
}

/// What the running or stopped step of `agent` said, under its row. A closed one still draws
/// its terminal out of sight, since a terminal keeps only what it was there to hear.
pub(super) fn strip(
    bench: &Workbench,
    agent: &Found,
    room: Room,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let open = strip_open(bench, agent);
    let ran = bench
        .agent_setup
        .ran()
        .filter(|(kind, ..)| *kind == agent.kind);
    let command = ran.map(|(_, command, _)| format!("$ {command}"));
    let terminal = ran.and_then(|_| setup::output(bench, this, cx));
    if !open {
        let area = strip_size(room);
        return terminal.map(|terminal| {
            div()
                .relative()
                .flex_none()
                .h(px(0.))
                .overflow_hidden()
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w(area.width)
                        .h(area.height)
                        .opacity(0.)
                        .child(terminal),
                )
                .into_any_element()
        });
    }
    let t = Tokens::get(cx).clone();
    let (title, words) = strip_words(bench, agent);
    let area = strip_size(room);
    let pad = room.fit(14., 8.);
    let mono = move |text: String, ink| {
        div()
            .flex_none()
            .font_family(theme::mono_font())
            .text_size(theme::ui_text(room.mono_size()))
            .line_height(relative(1.5))
            .text_color(ink)
            .child(text)
    };
    Some(
        div()
            .id("welcome-strip")
            .flex_none()
            .bg(t.surface_sunken)
            .px(px(room.list_edge()))
            .pt(px(room.fit(16., 8.)))
            .pb(px(room.fit(20., 10.)))
            .flex()
            .flex_col()
            .gap(px(room.fit(10., 6.)))
            .on_mouse_down(MouseButton::Left, keep_press)
            .child(
                div()
                    .flex_none()
                    .text_size(theme::ui_text(room.fit(15., 12.)))
                    .text_color(t.text_secondary)
                    .child(title),
            )
            .child(
                div()
                    .p(px(pad))
                    .rounded(theme::radius_3())
                    .border(theme::border())
                    .border_color(t.border)
                    .bg(t.surface_sunken)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .children(
                        command.map(|command| mono(command, t.text_tertiary).truncate().min_w_0()),
                    )
                    .children(
                        terminal.map(|terminal| div().w(area.width).h(area.height).child(terminal)),
                    )
                    .children(words.map(|words| mono(words, t.text_secondary))),
            )
            .into_any_element(),
    )
}
