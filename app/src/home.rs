use std::rc::Rc;

use crate::activity_view::Metric;
use crate::ui::Clicks;
use crate::workbench::actions;
use crate::workbench::actions::CommandId;

use gpui_kit::component::button::{Button as KitButton, ButtonVariants};
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Anchor, AnyElement, App, ClickEvent, Context, Div, FontWeight, InteractiveElement,
    IntoElement, MouseDownEvent, ParentElement, SharedString, StatefulInteractiveElement, Styled,
    WeakEntity, Window,
};

use crate::agents::menu::{AgentMenu, HeaderView};
use crate::icons::Icon;
use crate::theme::{
    self, Tokens, SPACE_1H, SPACE_2, SPACE_3, SPACE_6, TEXT_SM, TEXT_XL, TEXT_XS, TEXT_XS_H,
};
use crate::ui::{self, Button, IconButton, PaneHeader, Segmented, Variant};

use crate::agents::rows::AgentRow;
use crate::panes::DrawnTab;
use crate::workbench::{Strip, Workbench};
use crate::{chat, terminal};
use sikemux_view::layout::PaneKind;
use sikemux_view::workspace::ProjectInfo;

/// The calendar's metrics, in the order its buttons show.
pub const METRICS: [(Metric, &str); 5] = [
    (Metric::Tokens, n!("Tokens")),
    (Metric::Cost, n!("Cost")),
    (Metric::Commits, n!("Commits")),
    (Metric::AgentTime, n!("Agent time")),
    (Metric::Sessions, n!("Sessions")),
];

/// The stage: the tab in front, its views side by side, or what a project with nothing
/// open says.
pub fn stage(bench: &Workbench, window: &Window, cx: &mut Context<Workbench>) -> AnyElement {
    GLOWING.set(false);
    crate::ui::grain::welcome_stage_begin();
    let stage = stage_shown(bench, window, cx);
    crate::ui::grain::glow_shown(GLOWING.get(), cx);
    stage
}

thread_local! {
    /// Whether a view drawn in this pass of the stage shows a new chat's glow.
    static GLOWING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn stage_shown(bench: &Workbench, window: &Window, cx: &mut Context<Workbench>) -> AnyElement {
    if bench.settings.read(cx).is_open() {
        return crate::settings::view(bench, window, cx);
    }
    if bench.screen().is_some() {
        return crate::stage_screen::view(bench, window, cx);
    }
    if bench
        .strip()
        .is_some_and(|strip| bench.tabs(&strip).is_empty())
    {
        return div()
            .flex_1()
            .min_w_0()
            .child(ui::pane(cx).child(empty_stage(bench, cx)))
            .into_any_element();
    }
    let Some(front) = bench.stage_visit() else {
        return div().flex_1().min_w_0().into_any_element();
    };
    let shown = crate::track::stage(bench, &front, window, cx);
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .child(shown)
        .into_any_element()
}

/// One agent's view of a tab: its terminal or its chat under its header, or what a new
/// chat opens on.
pub fn agent_view(
    bench: &Workbench,
    drawn: DrawnTab<'_>,
    view: &str,
    agent: &str,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let project = match drawn.strip {
        Strip::Project(id) => bench.project_by_id(drawn.place, id),
        _ => None,
    };
    let agent = project.and_then(|project| bench.agent_at(drawn.place, &project.id, agent));
    if let Some(agent) = (agent.as_ref()).filter(|agent| bench.work_beside(&agent.id, cx)) {
        return ui::pane_frame(cx)
            .flex()
            .flex_col()
            .child(crate::ui::grain::pane_ground(Some(&agent.id), 0., cx))
            .child(crate::desk::tasks_desk(bench, &agent.id, true, cx))
            .into_any_element();
    }
    let header = agent
        .as_ref()
        .zip(project)
        .map(|(agent, project)| pane_header(bench, project, agent, drawn, view, cx));
    let glow = welcoming(bench, agent.as_ref(), cx);
    let shown = agent_shown(bench, project, agent.as_ref(), cx);
    under_header(
        agent.as_ref().map(|agent| agent.id.as_str()),
        header,
        shown,
        glow,
        cx,
    )
}

/// How strong a new chat's glow is in an agent's view: whole while nothing is said in it, and
/// falling to nothing as its welcome leaves after the person's first message.
fn welcoming(bench: &Workbench, agent: Option<&AgentRow>, cx: &App) -> f32 {
    let Some(agent) = agent else {
        return 1.;
    };
    if bench.in_terminal_at(&agent.place, &agent.id) || agent.lead.is_some() {
        return 0.;
    }
    match bench.chats.open.get(&agent.id) {
        Some(chat) => chat.welcome_gone(cx).map_or(0., |gone| 1. - gone),
        None => 1.,
    }
}

/// What an agent's view shows under its header.
fn agent_shown(
    bench: &Workbench,
    project: Option<&ProjectInfo>,
    agent: Option<&AgentRow>,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    if let Some((place, session)) =
        agent.and_then(|agent| bench.agent_terminal_at(&agent.place, &agent.id))
    {
        let terminal = terminal::pane(bench, &cx.entity(), &place, &session.to_string(), cx);
        return div().size_full().child(terminal).into_any_element();
    }
    if let Some(agent) = agent.filter(|agent| bench.in_terminal_at(&agent.place, &agent.id)) {
        let asleep = bench
            .terminal_asleep_at(&agent.place, &agent.id)
            .then(|| asleep_in_terminal(bench, agent, cx));
        return div().size_full().children(asleep).into_any_element();
    }
    if let Some((agent, chat)) =
        agent.and_then(|agent| Some((agent, bench.chats.open.get(&agent.id)?)))
    {
        let resumes = bench.view_at(&agent.place).is_some_and(|view| {
            view.workspace
                .agents
                .iter()
                .any(|saved| saved.id == agent.id && saved.resume_id.is_some())
        });
        let welcome = chat.welcome_gone(cx).map(|gone| {
            chat::status::connection_note(agent, chat, resumes, cx)
                .unwrap_or_else(|| welcome_for(project, 1. - gone, cx).into_any_element())
        });
        return chat::pane(bench, agent, chat, welcome, cx).into_any_element();
    }
    if agent.is_some_and(|agent| agent.lead.is_some()) {
        return div().size_full().into_any_element();
    }
    centred(welcome_for(project, 1., cx))
        .size_full()
        .into_any_element()
}

/// An agent pane: its header across the top, and what it shows below it, over a new chat's
/// glow as strong as `glow`, from 0 to 1, crossing over to the pane field as it falls.
fn under_header(
    agent: Option<&str>,
    header: Option<impl IntoElement>,
    shown: impl IntoElement,
    glow: f32,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    if glow > 0. {
        GLOWING.set(true);
    }
    ui::pane_frame(cx)
        .flex()
        .flex_col()
        .child(crate::ui::grain::pane_ground(agent, glow, cx))
        .children(header)
        .child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .p(px(ui::AGENT_INSET))
                .children(crate::ui::grain::burst_in(agent, cx))
                .child(shown),
        )
        .into_any_element()
}

/// A project with every tab closed, which would otherwise show nothing to click.
fn empty_stage(bench: &Workbench, cx: &mut Context<Workbench>) -> impl IntoElement {
    let hint = |id: CommandId| crate::keymap::hint(id, cx);
    let place = bench.place();
    let project = bench.project();
    let without_files = project.is_some_and(|project| !crate::run_place::has_files(project));
    let kept = project.and_then(|project| bench.kept_words(&place, project));
    let chat = Button::new("empty-new-chat", t!("New chat"), Variant::Outline)
        .keys(hint(actions::NewChat::ID))
        .disabled(bench.no_chat_reason().is_some())
        .on_click(cx.listener(|bench, _, window, cx| bench.new_chat(window, cx)));
    let open = |id: &'static str, label: &'static str, command: CommandId| {
        Button::new(id, label, Variant::Outline)
            .keys(hint(command))
            .on_click(move |_, window, cx| crate::keymap::dispatch(command, window, cx))
    };
    let empty = if without_files {
        ui::EmptyState::new(Icon::Agent, t!("No chats yet")).action(chat)
    } else {
        let openers = div()
            .flex()
            .gap(SPACE_2)
            .child(chat)
            .children(bench.runs_processes().then(|| {
                open(
                    "empty-new-terminal",
                    t!("New terminal"),
                    actions::NewTerminal::ID,
                )
            }))
            .child(open(
                "empty-open-browser",
                t!("Open browser"),
                actions::NewPage::ID,
            ))
            .child(open(
                "empty-open-file",
                t!("Open file"),
                actions::OpenFile::ID,
            ));
        ui::EmptyState::new(Icon::Folder, t!("Nothing open in this project")).action(openers)
    };
    div().size_full().flex().child(
        empty
            .when_some(kept, |empty, kept| empty.why(kept))
            .filling(),
    )
}

/// A terminal agent put to sleep: its CLI starts again on its saved session when woken.
fn asleep_in_terminal(bench: &Workbench, agent: &AgentRow, cx: &mut Context<Workbench>) -> Div {
    let t = Tokens::get(cx).clone();
    let label = bench.agent_name(&agent.provider).to_owned();
    let id = agent.id.clone();
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(SPACE_3)
        .child(
            ui::text(
                t!("{label} is asleep", label = label),
                TEXT_XS_H,
                FontWeight::NORMAL,
            )
            .text_color(t.text_secondary),
        )
        .child(
            Button::new("wake-terminal-agent", t!("Wake"), Variant::Outline)
                .on_click(cx.listener(move |bench, _, _, _| bench.switch_view(&id, true))),
        )
}

/// What a chat opens on before its first message: Sikemux's logo asking what is being made in
/// the project.
fn welcome_for(project: Option<&ProjectInfo>, shown: f32, cx: &App) -> impl IntoElement {
    let project = project.map(|project| project.name.clone());
    welcome_over(project.unwrap_or_default(), div(), shown, cx)
        .max_w(px(sikemux_browser::REPLY_COLUMN_WIDTH))
        .mx(px(22.))
}

/// Sikemux's mark in dots, asking what is being made in `project`, over `under`, as wide as it
/// is given and as solid as `shown`, from 0 to 1.
pub fn welcome_over(
    project: impl Into<SharedString>,
    under: impl IntoElement,
    shown: f32,
    cx: &App,
) -> Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .gap(SPACE_6)
        .opacity(shown)
        .child(logo(shown, cx))
        .child(greeting(project.into(), cx))
        .child(div().w_full().child(under))
}

fn logo(_shown: f32, _cx: &App) -> AnyElement {
    crate::ui::grain::welcome_mark(LOGO_SIZE).into_any_element()
}

const LOGO_SIZE: f32 = 116.;

/// Asking what is being made in the project.
fn greeting(project: SharedString, cx: &App) -> impl IntoElement {
    let t = Tokens::get(cx).clone();
    let asked = crate::i18n::tr(n!("What are we making in {project}?"));
    let (before, after) = asked
        .split_once("{project}")
        .unwrap_or(("What are we making in", "?"));
    div()
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .child(
            gpui::canvas(
                |bounds, _, _| crate::ui::grain::welcome_note_quiet(bounds),
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0(),
        )
        .child(
            div()
                .min_w_0()
                .flex()
                .items_center()
                .text_size(theme::ui_text(TEXT_XL))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(before.trim_end())
                .child(
                    ui::icon(Icon::Folder, 17.)
                        .ml(SPACE_2)
                        .mr(SPACE_1H)
                        .text_color(t.live),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_family(theme::mono_font())
                        .font_weight(FontWeight::NORMAL)
                        .text_size(theme::ui_text(18.))
                        .child(project),
                )
                .child(after),
        )
}

/// The welcome in the middle of the space it is given, across and down.
pub fn centred(welcome: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .justify_center()
        .child(div().w_full().flex().justify_center().child(welcome))
}

/// The welcome across the middle and resting on the bottom of the space it is given, so it sits
/// just over a composer drawn below it.
pub fn over_composer(welcome: impl IntoElement) -> Div {
    centred(welcome).justify_end().pb(SPACE_6 + SPACE_3)
}

fn pane_header(
    bench: &Workbench,
    project: &ProjectInfo,
    agent: &AgentRow,
    drawn: DrawnTab<'_>,
    view: &str,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let desk_open = crate::panes::views(&drawn.tab.pane)
        .find(|v| v.kind == PaneKind::Desk && v.target == &agent.id)
        .is_some_and(|desk| !bench.panes.shutting(desk.id));
    let terminal = bench
        .runs_processes_of(drawn.place, project)
        .then(|| crate::desk::terminal_button("agent-terminal", bench, &agent.id, cx).compact());
    let (tab, view, agent_id) = (drawn.tab.id.clone(), view.to_owned(), agent.id.clone());
    let shown = view.clone();
    let ask = bench.opened_on(&agent.id).map(|opened| {
        let outside = (bench.chats.open.get(&agent.id)).is_some_and(|chat| chat.outside);
        let words = vec![
            (SharedString::from(t!("Task #{id}", id = opened.id)), None),
            (SharedString::from(t!("Whole chat")), None),
        ];
        Segmented::words("agent-ask", words, usize::from(!opened.narrowed))
            .slide()
            .slot(64.)
            .marked(
                1,
                outside.then(|| t!("Something happened outside #{id}", id = opened.id)),
            )
            .on_select(
                cx.listener(|bench, picked: &usize, _, cx| bench.narrow_task(*picked == 0, cx)),
            )
    });
    agent_header(bench, project, agent, &shown, cx)
        .when_some(ask, PaneHeader::controls)
        .when_some(terminal, PaneHeader::action)
        .side(
            IconButton::new(
                "agent-desk",
                Icon::PanelRight,
                if desk_open {
                    t!("Close the desk")
                } else {
                    t!("Open the desk: browser, files, terminals")
                },
            )
            .compact()
            .pressed(desk_open)
            .on_click(cx.listener(move |bench, _, _, cx| {
                crate::keymap::count(actions::ToggleDesk::ID.name(), cx);
                bench.toggle_desk(&tab, &view, &agent_id, cx)
            })),
        )
}

/// What says which agent a view shows, wherever it shows: its mark, title and name, and what
/// can be done to it from anywhere.
fn agent_header(
    bench: &Workbench,
    project: &ProjectInfo,
    agent: &AgentRow,
    view: &str,
    cx: &mut Context<Workbench>,
) -> PaneHeader {
    let t = Tokens::get(cx).clone();
    let menu = AgentMenu::new(bench, &agent.id, cx).map(Rc::new);
    let in_terminal = bench.in_terminal_at(&agent.place, &agent.id);
    let has_chat = bench.has_chat(&agent.provider);
    let as_drawn = HeaderView {
        in_terminal,
        has_chat,
        working: agent.busy,
    };
    let more = KitButton::new("agent-more")
        .ghost()
        .compact()
        .w(px(24.))
        .h(px(24.))
        .tooltip(t!("More"))
        .child(ui::icon(Icon::More, 14.).text_color(t.text_secondary))
        .dropdown_menu_with_anchor(
            Anchor::TopRight,
            ui::menu(move |popup, window, cx| match &menu {
                Some(menu) => menu.in_header(&as_drawn, popup.min_w(px(236.)), window, cx),
                None => popup,
            }),
        );
    let shared = agent.id.clone();
    let shared_project = Some(project.path.to_string_lossy().into_owned());
    let open_share_dialog = cx.listener({
        let shared = shared.clone();
        move |bench, _, window, cx| bench.open_share(&shared, window, cx)
    });
    let share = match bench.share_of(&agent.id) {
        Some(share) => {
            let viewers = share.viewers;
            div()
                .id("agent-share")
                .h(px(24.))
                .min_w(px(24.))
                .px(SPACE_1H)
                .flex()
                .items_center()
                .justify_center()
                .gap(px(3.))
                .rounded(crate::theme::radius_2())
                .text_size(crate::theme::ui_text(TEXT_XS))
                .text_color(t.live)
                .tooltip(ui::tooltip(crate::share::watching(share)))
                .clicks(open_share_dialog)
                .child(ui::icon(Icon::Eye, 13.).text_color(t.live))
                .when(viewers > 0, |button| button.child(viewers.to_string()))
                .into_any_element()
        }
        None => {
            let weak = cx.weak_entity();
            KitButton::new("agent-share")
                .ghost()
                .compact()
                .w(px(24.))
                .h(px(24.))
                .tooltip(t!("Share"))
                .child(ui::icon(Icon::Share, 14.).text_color(t.text_secondary))
                .dropdown_menu_with_anchor(
                    Anchor::TopRight,
                    ui::menu(move |popup, _, _| {
                        share_menu(popup.min_w(px(236.)), &weak, &shared, &shared_project)
                    }),
                )
                .into_any_element()
        }
    };
    let id = agent.id.clone();
    let editing = bench
        .overlays
        .retitling
        .as_ref()
        .filter(|retitling| retitling.agent == agent.id && !retitling.in_rail)
        .map(|retitling| retitle_field(retitling, 13.5, cx).min_w(px(160.)));
    let title = match editing {
        Some(field) => field.into_any_element(),
        None => {
            let title = match agent.chief {
                true => {
                    let place = crate::rail::chief_of(bench, &agent.place, project);
                    crate::recents::chief_title(view, place, agent, cx)
                }
                false => crate::recents::title(view, agent, cx),
            };
            let renamed = !agent.chief;
            // The title takes the first press itself, so the second is caught on its way down.
            let rename = cx.listener(move |bench, press: &MouseDownEvent, window, cx| {
                if renamed && press.click_count == 2 {
                    cx.stop_propagation();
                    bench.retitle(&id, false, window, cx);
                }
            });
            div()
                .flex()
                .min_w_0()
                .capture_any_mouse_down(rename)
                .child(title)
                .into_any_element()
        }
    };
    let weak = cx.weak_entity();
    let chain = (!agent.chief)
        .then(|| chain_to(bench, project, agent, &weak, cx))
        .flatten();
    let side = side_of(bench, agent, cx);
    PaneHeader::new(agent.title.clone())
        .when_some(chain, PaneHeader::back)
        .title_view(title)
        .mark(match (agent.chief, agent.face.is_some()) {
            (true, _) => agent.mark(16., cx),
            (false, true) => {
                let picked = agent.id.clone();
                div()
                    .id("agent-buddy")
                    .tooltip(ui::tooltip(t!("Change buddy")))
                    .child(agent.mark(16., cx))
                    .clicks(
                        cx.listener(move |bench, _, _, cx| bench.open_buddy_picker(&picked, cx)),
                    )
                    .into_any_element()
            }
            (false, false) => ui::mark(&agent.provider, 16., cx).into_any_element(),
        })
        .when_some(agent.handle().filter(|_| !agent.chief), |header, name| {
            header.name(format!("@{name}"))
        })
        .when_some(side, PaneHeader::fact)
        .when_some(
            agent.turn.as_ref().filter(|_| in_terminal),
            |header, turn| {
                header.fact(crate::turn_line::header(
                    turn,
                    &agent.provider,
                    SharedString::from(format!("turn-head:{}", agent.id)),
                ))
            },
        )
        .when_some(
            in_terminal
                .then(|| crate::worktrees::head::pull_badge(bench, &agent.id, cx))
                .flatten(),
            |header, badge| header.action(badge),
        )
        .when(has_chat, |header| header.action(share))
        .action(more)
}

/// Does `work` once the menu that asked for it has closed.
fn after(
    weak: &WeakEntity<Workbench>,
    work: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let (weak, work) = (weak.clone(), Rc::new(work));
    move |_, window, cx| {
        let (weak, work) = (weak.clone(), work.clone());
        window.defer(cx, move |window, cx| {
            let _ = weak.update(cx, |bench, cx| work(bench, window, cx));
        });
    }
}

/// The two ways a chat reaches someone else.
fn share_menu(
    popup: PopupMenu,
    weak: &WeakEntity<Workbench>,
    agent: &str,
    project: &Option<String>,
) -> PopupMenu {
    let linked = agent.to_owned();
    let subject = crate::send_to::SendSubject::Chat {
        agent_id: agent.to_owned(),
        project: project.clone(),
    };
    popup
        .item(
            PopupMenuItem::new(t!("Create a read-only link"))
                .icon(Icon::Link)
                .on_click(after(weak, move |bench, window, cx| {
                    bench.open_share(&linked, window, cx)
                })),
        )
        .item(
            PopupMenuItem::new(t!("Send to a teammate"))
                .icon(Icon::User)
                .on_click(after(weak, move |bench, window, cx| {
                    bench.open_send_to_teammate(subject.clone(), window, cx)
                })),
        )
}

/// A side chat's tag naming the chat it was opened beside, which brings that chat to the front.
fn side_of(bench: &Workbench, agent: &AgentRow, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let main = bench
        .saved_agent_at(&agent.place, &agent.id)?
        .side_of
        .clone()?;
    let name = bench.agent_by_id(&main)?.name?;
    let t = Tokens::get(cx);
    Some(
        div()
            .id("side-of")
            .px(SPACE_1H)
            .rounded(crate::theme::radius_1())
            .bg(t.surface_chosen)
            .text_size(crate::theme::ui_text(TEXT_XS))
            .text_color(t.text_tertiary)
            .hover(|tag| tag.text_color(t.text_primary))
            .tooltip(ui::tooltip(t!("Go to the main chat")))
            .clicks(cx.listener(move |bench, _, _, cx| bench.open_agent(&main, cx)))
            .child(t!("side of @{name}", name = name))
            .into_any_element(),
    )
}

/// The chain down to a worker in a project with a chief, leading its header: @Chief, then each
/// lead above it from the top down, each as its chip, which opens it.
fn chain_to(
    bench: &Workbench,
    project: &ProjectInfo,
    agent: &AgentRow,
    weak: &gpui_kit::WeakEntity<Workbench>,
    cx: &App,
) -> Option<AnyElement> {
    let chief_id = project.chief.as_deref()?;
    let t = Tokens::get(cx);
    let chief = bench.agent_by_id(chief_id);
    let mut leads: Vec<AgentRow> = Vec::new();
    let mut at = agent.id.clone();
    while let Some(lead) = bench
        .saved_agent_at(&agent.place, &at)
        .and_then(|saved| saved.lead.clone())
    {
        if project.chief.as_deref() == Some(lead.as_str())
            || lead == agent.id
            || leads.iter().any(|row| row.id == lead)
        {
            break;
        }
        let Some(row) = bench.agent_by_id(&lead) else {
            break;
        };
        leads.push(row);
        at = lead;
    }
    let step = |row: &AgentRow| {
        div()
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .child(crate::chat::agent_pill(row, TEXT_SM, weak, cx))
            .child(
                ui::icon(Icon::Chevron, 10.)
                    .flex_none()
                    .text_color(t.text_disabled),
            )
    };
    Some(
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(SPACE_1H)
            .text_size(crate::theme::ui_text(TEXT_SM))
            .text_color(t.text_secondary)
            .children(chief.iter().chain(leads.iter().rev()).map(step))
            .into_any_element(),
    )
}

/// The field an agent's title is edited in, at `size`; Escape leaves the title as it was.
pub fn retitle_field(
    retitling: &crate::agents::retitle::Retitling,
    size: f32,
    cx: &mut Context<Workbench>,
) -> gpui_kit::Div {
    let t = Tokens::get(cx).clone();
    div()
        .key_context("Retitle")
        .on_action(
            cx.listener(|bench, _: &crate::keymap::CancelRetitle, _, cx| {
                bench.finish_retitle(false, cx)
            }),
        )
        .child(
            Input::new(&retitling.input)
                .appearance(false)
                .p_0()
                .text_size(crate::theme::ui_text(size))
                .text_color(t.text_primary),
        )
}
