//! Every command the window runs, each declared once: its action and id, what it does, and how
//! it stands with what covers the window. The ids, labels and keys are the shared table's. Which
//! commands the usage report counts is the core's own privacy list, `COMMANDS` in
//! `activity_log/features.rs`, so a new command is counted only once it is added there.

use gpui_kit::{App, Context, Div, InteractiveElement, Stateful, Window};
use sikemux_calls::call;
use sikemux_view::layout::SplitDir;

use super::Workbench;
use crate::core::{Ask, Asks};
use crate::keymap::{Minimize, RunProjectAction, ToggleFullScreen, Zoom};
use crate::panes::Towards;
use crate::rail::Rail;
use crate::store::WindowScope;
use crate::windows::Start;
use sikemux_calls::params::NoParams;

/// A command's id, made only by its row below, so naming a command that is not there does not
/// compile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommandId(&'static str);

impl CommandId {
    pub fn name(self) -> &'static str {
        self.0
    }
}

/// How a command stands with what covers the window.
#[derive(Clone, Copy, PartialEq)]
pub enum Applies {
    /// It still works while a palette, picker or other view with `Modal` in its context has the
    /// keys, as on the Mac: it opens another palette or Settings.
    OverModals,
    /// It leaves Settings open; any other closes it first.
    KeepsSettings,
    /// While Settings covers the window it closes Settings, not a tab or project behind it.
    ClosesSettings,
    /// It acts on a desk's page only while the keys are in it, leaving the same keys to the
    /// editor and everything else.
    OnPage,
}

/// Whether command `id` stands with what covers the window as `applies` says.
pub fn applies(id: &str, applies: Applies) -> bool {
    APPLIES
        .iter()
        .any(|(command, held)| *command == id && held.contains(&applies))
}

/// Runs `run` on the workbench.
fn opening<A: gpui::Action>(
    cx: &Context<Workbench>,
    run: fn(&mut Workbench, &mut Window, &mut Context<Workbench>),
) -> impl Fn(&A, &mut Window, &mut App) + use<A> {
    let this = cx.weak_entity();
    move |_: &A, window: &mut Window, cx: &mut App| {
        this.update(cx, |bench, cx| run(bench, window, cx)).ok();
    }
}

macro_rules! commands {
    ($(
        $(#[$doc:meta])*
        $name:ident = $id:literal $(($($applies:ident),*))? $how:ident $run:expr;
    )*) => {
        $(
            $(#[$doc])*
            #[derive(Clone, Default, PartialEq, gpui::Action)]
            #[action(name = $id)]
            pub struct $name;

            impl $name {
                pub const ID: CommandId = CommandId($id);
            }
        )*

        const APPLIES: &[(&str, &[Applies])] = &[
            $(($id, &[$($(Applies::$applies),*)?]),)*
        ];

        /// Has the window's root run each command.
        pub(super) fn listen(shell: Stateful<Div>, cx: &Context<Workbench>) -> Stateful<Div> {
            shell$(.on_action(commands!(@$how $name, $run, cx)))*
        }
    };
    (@acts $name:ident, $run:expr, $cx:ident) => {
        $cx.listener(|bench, _: &$name, window, cx| {
            let run: fn(&mut Workbench, &mut Window, &mut Context<Workbench>) = $run;
            run(bench, window, cx)
        })
    };
    (@opens $name:ident, $run:expr, $cx:ident) => {
        opening::<$name>($cx, $run)
    };
}

commands! {
    /// Closes the project or host in front, asking first when it would stop agents at
    /// work or lose unsaved files.
    ClosePlace = "session.close" (ClosesSettings) acts |bench, _, cx| bench.close_place(cx);
    /// Goes back to the project or host in front before this one.
    LastPlace = "session.lastUsed" acts |bench, _, cx| bench.go_to_last_place(cx);
    /// Jumps from the projects to the hosts, or back.
    NextGroup = "session.nextGroup" acts |bench, _, cx| bench.next_group(cx);
    /// Starts or ends a live voice call with the active agent or @Chief.
    ToggleLiveCall = "voice.liveCall" acts |bench, window, cx| bench.toggle_live_call(window, cx);
    /// Lets the agent in front run without asking, or has it ask again.
    ToggleYolo = "agent.permissions" acts |bench, _, cx| bench.toggle_yolo_in_front(cx);
    /// The tab rail's terminals.
    FocusTerminals = "session.command" opens |bench, _, _| {
        bench.target().call_typed::<call::ShowTerminals>(NoParams {});
    };
    FocusFiles = "window.files" opens |bench, _, cx| bench.focus_files(cx);
    FocusAgents = "window.agents" opens Workbench::focus_agents;
    FocusHosts = "window.hosts" opens |bench, _, cx| bench.open_hosts(None, cx);
    /// Every agent on every host, as a wall or a map.
    FocusSwarm = "window.swarm" opens |bench, _, cx| bench.open_swarm(cx);
    /// Where a thought is dropped and the core sends it to the right chief.
    FocusThoughts = "window.thoughts" opens |bench, _, cx| bench.open_thoughts(cx);
    /// Stops every agent on every host, or lets them work again.
    ToggleFreeze = "swarm.freeze" acts |bench, _, cx| bench.toggle_freeze(cx);
    FocusPlaybook = "window.playbook" opens |bench, _, _| bench.open_playbook();
    /// The pages agents showed in the project in front, on the tab rail.
    FocusPages = "window.pages" opens |bench, _, cx| bench.open_rail_on(sikemux_view::prefs::TabRailPage::Pages, cx);
    /// The mods that show in the project in front, on the tab rail.
    FocusMods = "window.mods" opens |bench, _, cx| bench.open_rail_on(sikemux_view::prefs::TabRailPage::Mods, cx);
    /// The project's tasks on the nearest agent's desk.
    FocusTasks = "window.tasks" opens |bench, _, cx| bench.front_tasks(cx);
    /// Moves the keys to the next of the window's areas: the rails and the view in front.
    NextArea = "window.nextArea" acts |bench, window, cx| bench.step_area(1, window, cx);
    PreviousArea = "window.previousArea" acts |bench, window, cx| bench.step_area(-1, window, cx);
    NextPlace = "session.next" acts |bench, window, cx| bench.step_place(1, window, cx);
    PreviousPlace = "session.previous" acts |bench, window, cx| bench.step_place(-1, window, cx);
    OpenCommands = "palette.commands" (OverModals) acts |bench, window, cx| {
        bench.toggle_commands(window, cx)
    };
    /// Another window over the same projects and agents.
    NewWindow = "window.new" acts |_, window, cx| {
        crate::windows::open_beside(window, WindowScope::All, Start::Free, cx)
    };
    CloseWindow = "window.close" acts |bench, window, cx| bench.close_window(window, cx);
    OpenSpaceWindow = "window.openSpace" acts |bench, window, cx| {
        bench.toggle_space_windows(window, cx)
    };
    OpenProjectWindow = "window.openProject" acts |bench, window, cx| {
        bench.toggle_project_windows(window, cx)
    };
    ChooseAgent = "agent.choose" acts |bench, window, cx| bench.toggle_agent_palette(window, cx);
    OpenProject = "project.open" acts |bench, window, cx| {
        bench.toggle_picker(crate::pickers::picker::Picking::Projects, window, cx)
    };
    OpenHost = "ssh.open" acts |bench, window, cx| {
        bench.toggle_picker(crate::pickers::picker::Picking::Hosts, window, cx)
    };
    OpenPlace = "session.open" acts |bench, window, cx| {
        bench.toggle_picker(crate::pickers::picker::Picking::Both, window, cx)
    };
    OpenMod = "palette.mods" acts |bench, window, cx| bench.toggle_mods_palette(window, cx);
    SwitchTheme = "theme.switch" acts |bench, window, cx| bench.toggle_theme_palette(window, cx);
    OpenFile = "palette.files" (OverModals) acts |bench, window, cx| {
        bench.toggle_finder(window, cx);
        bench.redraw(super::PartSet::FINDER | super::PartSet::SHELL, cx);
    };
    /// Beside the chat in front, on its desk, else in the project.
    NewTerminal = "terminal.new" opens |bench, _, cx| bench.new_terminal_here(cx);
    Triage = "sikemux.triage" opens |bench, _, cx| bench.triage(cx);
    /// Bigger text in the chat, editor or terminal that has the focus, or zooms a desk page.
    TextSizeIncrease = "text.sizeIncrease" (KeepsSettings) acts |bench, window, cx| {
        bench.resize_front_text(Some(true), window, cx)
    };
    TextSizeDecrease = "text.sizeDecrease" (KeepsSettings) acts |bench, window, cx| {
        bench.resize_front_text(Some(false), window, cx)
    };
    TextSizeReset = "text.sizeReset" (KeepsSettings) acts |bench, window, cx| {
        bench.resize_front_text(None, window, cx)
    };
    FocusGit = "window.git" opens |bench, _, cx| bench.open_git(cx);
    ToggleSettings = "settings.toggle" (OverModals) acts |bench, window, cx| {
        crate::settings::toggle(bench, window, cx)
    };
    /// Starts a chat with the agent the rail is set to.
    NewChat = "agent.new" opens Workbench::new_chat;
    /// Brings the project's terminal forward, opening one when it has none.
    FocusTerminal = "window.terminal" opens |bench, _, cx| bench.focus_terminal(cx);
    ToggleDesk = "desk.toggle" acts |bench, _, cx| bench.toggle_front_desk(cx);
    /// Hides the agent beside its desk, or brings it back.
    DeskAlone = "desk.alone" acts |bench, _, cx| bench.toggle_desk_alone(cx);
    NewPage = "browser.tabNew" opens |bench, _, cx| bench.new_front_page(cx);
    ReopenPage = "browser.tabReopen" opens |bench, _, cx| bench.reopen_front_page(cx);
    FocusAddress = "browser.address" acts |bench, _, cx| bench.focus_front_address(cx);
    /// Each box dragged over the front agent's page goes to the project's front chat.
    Snip = "browser.snip" acts |bench, _, cx| bench.toggle_front_snip(cx);
    /// The window of the app in front of every other, to the project's front chat.
    SnapShot = "chat.snapshot" acts |bench, window, cx| bench.snapshot(None, false, window, cx);
    ReloadPage = "browser.reload" (OnPage) acts |bench, _, cx| bench.reload_front_page(cx);
    PageBack = "browser.back" (OnPage) acts |bench, _, cx| bench.step_front_page(-1, cx);
    PageForward = "browser.forward" (OnPage) acts |bench, _, cx| bench.step_front_page(1, cx);
    /// The tab that was in front before this one, in whichever project or host; on a desk's
    /// page, ⌘[ goes back in the page.
    GoBack = "navigation.back" acts |bench, _, cx| bench.step_visit(-1, cx);
    GoForward = "navigation.forward" acts |bench, _, cx| bench.step_visit(1, cx);
    NewSimulator = "simulator.new" acts |bench, _, cx| {
        bench.front_simulator(cx);
        bench.parts.redraw_stage(cx);
    };
    PreviousTab = "window.previous" acts |bench, window, cx| {
        if !bench.step_desk_page(-1, window, cx) {
            bench.step_tab(-1, cx);
        }
    };
    NextTab = "window.next" acts |bench, window, cx| {
        if !bench.step_desk_page(1, window, cx) {
            bench.step_tab(1, cx);
        }
    };
    /// The chat in front before this one, through a list while ⌃ is held.
    PreviousRecent = "tab.previous" acts |bench, window, cx| bench.step_recent(-1, window, cx);
    NextRecent = "tab.next" acts |bench, window, cx| bench.step_recent(1, window, cx);
    GoToRow1 = "tab.goto1" acts |bench, _, cx| bench.open_numbered(1, cx);
    GoToRow2 = "tab.goto2" acts |bench, _, cx| bench.open_numbered(2, cx);
    GoToRow3 = "tab.goto3" acts |bench, _, cx| bench.open_numbered(3, cx);
    GoToRow4 = "tab.goto4" acts |bench, _, cx| bench.open_numbered(4, cx);
    GoToRow5 = "tab.goto5" acts |bench, _, cx| bench.open_numbered(5, cx);
    GoToRow6 = "tab.goto6" acts |bench, _, cx| bench.open_numbered(6, cx);
    GoToRow7 = "tab.goto7" acts |bench, _, cx| bench.open_numbered(7, cx);
    GoToRow8 = "tab.goto8" acts |bench, _, cx| bench.open_numbered(8, cx);
    GoToRow9 = "tab.goto9" acts |bench, _, cx| bench.open_numbered(9, cx);
    GoToSpace1 = "space.goto1" acts |bench, _, cx| bench.go_to_space(0, cx);
    GoToSpace2 = "space.goto2" acts |bench, _, cx| bench.go_to_space(1, cx);
    GoToSpace3 = "space.goto3" acts |bench, _, cx| bench.go_to_space(2, cx);
    GoToSpace4 = "space.goto4" acts |bench, _, cx| bench.go_to_space(3, cx);
    GoToSpace5 = "space.goto5" acts |bench, _, cx| bench.go_to_space(4, cx);
    GoToSpace6 = "space.goto6" acts |bench, _, cx| bench.go_to_space(5, cx);
    GoToSpace7 = "space.goto7" acts |bench, _, cx| bench.go_to_space(6, cx);
    GoToSpace8 = "space.goto8" acts |bench, _, cx| bench.go_to_space(7, cx);
    GoToSpace9 = "space.goto9" acts |bench, _, cx| bench.go_to_space(8, cx);
    CloseTab = "pane.close" (ClosesSettings) acts |bench, window, cx| bench.close_front(window, cx);
    /// Hides both rails.
    FocusMode = "view.focusMode" acts |bench, _, cx| bench.toggle_focus_mode(cx);
    /// Keeps a rail open, or closes it, from the View menu.
    ToggleSideRail = "view.sideRail" acts |bench, _, cx| bench.toggle_rail(Rail::Side, cx);
    ToggleAgentsRail = "view.agentsRail" acts |bench, _, cx| bench.toggle_rail(Rail::Agents, cx);
    /// A new shell beside the view in focus, to its right or below it, or behind it as a tab.
    SplitRow = "pane.splitRow" acts |bench, _, cx| bench.split_front(SplitDir::Row, cx);
    SplitColumn = "pane.splitColumn" acts |bench, _, cx| bench.split_front(SplitDir::Column, cx);
    SplitStack = "pane.splitStack" acts |bench, _, cx| bench.split_front(SplitDir::Stack, cx);
    FocusLeft = "pane.focusLeft" acts |bench, window, cx| {
        bench.focus_towards(Towards::Left, window, cx)
    };
    FocusRight = "pane.focusRight" acts |bench, window, cx| {
        bench.focus_towards(Towards::Right, window, cx)
    };
    FocusUp = "pane.focusUp" acts |bench, window, cx| {
        bench.focus_towards(Towards::Up, window, cx)
    };
    FocusDown = "pane.focusDown" acts |bench, window, cx| {
        bench.focus_towards(Towards::Down, window, cx)
    };
    ResizeLeft = "pane.resizeLeft" acts |bench, _, _| bench.resize_towards(Towards::Left);
    ResizeRight = "pane.resizeRight" acts |bench, _, _| bench.resize_towards(Towards::Right);
    ResizeUp = "pane.resizeUp" acts |bench, _, _| bench.resize_towards(Towards::Up);
    ResizeDown = "pane.resizeDown" acts |bench, _, _| bench.resize_towards(Towards::Down);
    /// The view in focus fills its tab, or gives the room back.
    ZoomPane = "pane.zoom" acts |bench, _, cx| bench.toggle_zoom(cx);
    /// Stops every agent and terminal the core runs, then quits.
    QuitAndStopEverything = "app.quitAndStopEverything" acts |bench, _, _| {
        let _ = bench.asks.send(Ask::Shutdown);
    };
    /// Asks for a newer version and says in a toast how that went.
    CheckForUpdates = "app.checkForUpdates" acts |bench, _, cx| {
        crate::settings::check_now(bench, cx)
    };
    /// The sheet a bug report is written in, before it is filed on the public tracker.
    ReportBug = "support.reportBug" opens |bench, window, cx| {
        crate::screens::bug_report::open(bench, Default::default(), window, cx)
    };
}

/// What the window runs that takes more than its name, or needs only the window.
pub(super) fn listen_others(shell: Stateful<Div>, cx: &Context<Workbench>) -> Stateful<Div> {
    shell
        .on_action(cx.listener(|bench, action: &RunProjectAction, _, cx| {
            bench.run_command(
                crate::commands::Which::Action(action.id.clone()),
                action.label.clone(),
                cx,
            )
        }))
        .on_action(cx.listener(|bench, open: &crate::editor::OpenAt, _, cx| {
            crate::editor::go(bench, open.clone(), cx)
        }))
        .on_action(|_: &Minimize, window, _| window.minimize_window())
        .on_action(|_: &Zoom, window, _| window.zoom_window())
        .on_action(|_: &ToggleFullScreen, window, _| window.toggle_fullscreen())
}

/// Sets up what each part of the app binds or keeps for the whole app, once.
pub(crate) fn install(asks: Asks, cx: &mut App) {
    crate::faces::install(cx);
    crate::file_icons::install(cx);
    crate::syntax::install(cx);
    crate::pickers::finder::install(cx);
    crate::palette::install(cx);
    crate::desk::install(cx);
    crate::screens::welcome::install(cx);
    crate::keymap::install(asks, cx);
    crate::chat::install(cx);
    crate::calls::install(cx);
    crate::terminal::install(cx);
    crate::files::install(cx);
    crate::ui::keyed::install(cx);
    crate::command_popup::install(cx);
    crate::process_share::install(cx);
    crate::pairing::install(cx);
    crate::editor::install(cx);
    crate::settings::install(cx);
    crate::hosts::page::install(cx);
    crate::pages::library::install(cx);
    crate::work::install(cx);
    crate::swarm::install(cx);
    crate::thoughts::install(cx);
    crate::pickers::project_switcher::install(cx);
    crate::pickers::host_picker::install(cx);
    crate::chat::model_picker::install(cx);
    crate::send_to::install(cx);
    crate::git::pane::install(cx);
}
