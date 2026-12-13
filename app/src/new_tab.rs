//! New…: every kind of tab the window can open, each by the command that opens
//! it, so a kind joins the list once the window can do its command.

use crate::workbench::actions;
use crate::workbench::actions::CommandId;
use gpui_kit::{Context, Window};

use sikemux_view::layout::PaneKind;

use crate::hosts::HostChoice;
use crate::icons::Icon;
use crate::keymap;
use crate::palette::{Mark, Row, Spec};
use crate::workbench::{Strip, Workbench};

struct Choice {
    command: CommandId,
    label: &'static str,
    detail: &'static str,
    icon: Icon,
    /// Opens only in a project, not on an SSH host.
    in_project: bool,
}

impl Choice {
    /// A tab of `kind`, called and marked as such tabs are.
    fn of(kind: PaneKind, command: CommandId, detail: &'static str, in_project: bool) -> Self {
        let kind = crate::pane_kind::of(kind);
        Self {
            command,
            label: kind.label,
            detail,
            icon: kind.icon,
            in_project,
        }
    }
}

fn choices() -> [Choice; 9] {
    [
        Choice::of(
            PaneKind::Terminal,
            actions::NewTerminal::ID,
            t!("A new shell"),
            false,
        ),
        Choice::of(
            PaneKind::Agent,
            actions::ChooseAgent::ID,
            t!("Start or resume an agent"),
            true,
        ),
        Choice {
            command: actions::NewPage::ID,
            label: t!("Browser"),
            detail: t!("A page on the agent's desk"),
            icon: Icon::Globe,
            in_project: true,
        },
        Choice {
            command: actions::NewSimulator::ID,
            label: t!("Simulator"),
            detail: t!("Drive a phone on the agent's desk"),
            icon: Icon::Phone,
            in_project: true,
        },
        Choice::of(
            PaneKind::Files,
            actions::OpenFile::ID,
            t!("Open a project file"),
            true,
        ),
        Choice::of(
            PaneKind::Git,
            actions::FocusGit::ID,
            t!("Review diffs, pull, push and open a PR"),
            true,
        ),
        Choice::of(
            PaneKind::Hosts,
            actions::FocusHosts::ID,
            t!("Hosts and paired phones"),
            false,
        ),
        Choice::of(
            PaneKind::Swarm,
            actions::FocusSwarm::ID,
            t!("Your agents at a glance, what they spend, and the brake"),
            false,
        ),
        Choice {
            command: actions::OpenMod::ID,
            label: t!("Mod"),
            detail: t!("A panel you or an agent made"),
            icon: Icon::Puzzle,
            in_project: false,
        },
    ]
}

/// The row that sets Sikemux up on the SSH host in front.
const INSTALL: &str = "host.install";

impl Workbench {
    pub fn toggle_new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // An SSH host without Sikemux is a shell: a login there, or installing Sikemux (ADR 0019).
        if let HostChoice::Ssh(alias) = self.chosen_host() {
            return self.toggle_ssh_new_tab(alias, window, cx);
        }
        let in_project = matches!(self.strip(), Some(Strip::Project(_)));
        let rows = choices()
            .iter()
            .filter(|choice| {
                cfg!(target_os = "macos") || choice.command != actions::NewSimulator::ID
            })
            .map(|choice| {
                let shut = choice.in_project && !in_project;
                Row::new(choice.command.name(), choice.label)
                    .meta(if shut {
                        t!("open a project first")
                    } else {
                        choice.detail
                    })
                    .keys(keymap::hint(choice.command, cx))
                    .mark(Mark::Icon(choice.icon))
                    .disabled(shut)
            })
            .collect();
        let spec = Spec::new(
            "palette.newTab",
            t!("open a new tab…"),
            rows,
            |row, _, window, cx| {
                keymap::dispatch_named(&row.key, window, cx);
            },
        )
        .numbered()
        .width(440.);
        self.toggle_palette(spec, window, cx);
    }

    fn toggle_ssh_new_tab(&mut self, alias: String, window: &mut Window, cx: &mut Context<Self>) {
        let (set_up_icon, set_up_label) = self.set_up_label(&alias);
        let rows = vec![
            Row::new(actions::NewTerminal::ID.name(), t!("SSH terminal"))
                .meta(t!("A new login on {alias}", alias = alias))
                .keys(keymap::hint(actions::NewTerminal::ID, cx))
                .mark(Mark::Icon(Icon::Terminal)),
            Row::new(INSTALL, set_up_label)
                .meta(t!(
                    "What Sikemux is on {alias}, and what sets it up",
                    alias = alias
                ))
                .keys(keymap::hint(actions::NewChat::ID, cx))
                .mark(Mark::Icon(set_up_icon)),
        ];
        let spec = Spec::new(
            "palette.newTab",
            t!("open a new tab…"),
            rows,
            move |row, bench, window, cx| match row.key.as_ref() {
                INSTALL => bench.open_install_pane(&alias),
                command => keymap::dispatch_named(command, window, cx),
            },
        )
        .width(440.);
        self.toggle_palette(spec, window, cx);
    }
}
