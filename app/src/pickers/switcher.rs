//! ⌃`: holding ⌃ and pressing ` steps through the projects and the SSH hosts
//! open beside them; letting go of ⌃ opens the one reached, and Esc stays put.

use gpui_kit::{AnyElement, App, Context, KeyDownEvent, Modifiers, ModifiersChangedEvent, Window};
use sikemux_calls::call;
use sikemux_calls::params::NoParams;
use sikemux_wire::protocol::AgentStatus;

use super::switch_list::{
    self, Following, StateWords, SwitchList, SwitchMark, SwitchRow, SwitchState,
};
use crate::copies::{Folded, HostCopy};
use crate::hosts::Place;
use crate::icons::Icon;
use crate::rail::{chief_of, standing, PlaceMark};
use crate::ui;
use crate::workbench::{Strip, Workbench};

/// Letters of a folder's path that fit beside its name.
const PATH_MOST: usize = 36;

/// The modifier the person holds while stepping, which opens the place when let go.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Held {
    Control,
    Alt,
    Command,
}

impl Held {
    pub(crate) fn of(modifiers: &Modifiers) -> Option<Self> {
        if modifiers.control {
            Some(Held::Control)
        } else if modifiers.alt {
            Some(Held::Alt)
        } else if modifiers.platform {
            Some(Held::Command)
        } else {
            None
        }
    }

    pub(crate) fn held(self, modifiers: &Modifiers) -> bool {
        match self {
            Held::Control => modifiers.control,
            Held::Alt => modifiers.alt,
            Held::Command => modifiers.platform,
        }
    }

    pub(crate) fn glyph(self) -> &'static str {
        match (self, cfg!(target_os = "macos")) {
            (Held::Control, true) => "⌃",
            (Held::Alt, true) => "⌥",
            (Held::Command, true) => "⌘",
            (Held::Control, false) => "Ctrl",
            (Held::Alt, false) => "Alt",
            (Held::Command, false) => "Super",
        }
    }
}

pub struct PlaceSwitcher {
    places: Vec<Strip>,
    at: usize,
    held: Held,
    following: Following,
}

impl Workbench {
    /// Every project in the rail's order, then the terminals of no project when one is open.
    pub(crate) fn strips_in_order(&self) -> Vec<Strip> {
        let projects = self
            .projects()
            .iter()
            .map(|project| Strip::Project(project.id.clone()));
        let terminals =
            (self.this_view()).is_some_and(|view| !view.layout.terminals.tabs.is_empty());
        projects
            .chain(terminals.then_some(Strip::Terminals))
            .collect()
    }

    /// Steps `by` places on among those of the kind in front: in the switcher while a modifier is held, else at once.
    pub fn step_place(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(switcher) = self.overlays.switcher.as_mut() {
            let count = switcher.places.len();
            switcher.at = crate::ui::list_picker::stepped(switcher.at, by, count);
            return self.parts.redraw(&self.parts.finder, cx);
        }
        let front = self.strip();
        let places: Vec<Strip> = self
            .strips_in_order()
            .into_iter()
            .filter(|place| {
                front.as_ref().is_none_or(|front| {
                    std::mem::discriminant(place) == std::mem::discriminant(front)
                })
            })
            .collect();
        if places.len() < 2 {
            return;
        }
        let here = self
            .strip()
            .and_then(|strip| places.iter().position(|place| *place == strip))
            .unwrap_or(0);
        let at = crate::ui::list_picker::stepped(here, by, places.len());
        match Held::of(&window.modifiers()) {
            Some(held) => {
                self.overlays.recents = None;
                self.overlays.switcher = Some(PlaceSwitcher {
                    places,
                    at,
                    held,
                    following: Following::default(),
                });
                self.parts.redraw(&self.parts.finder, cx);
                cx.notify();
            }
            None => {
                if let Some(place) = places.get(at).cloned() {
                    self.show_strip(&place, cx);
                }
            }
        }
    }

    pub fn modifiers_changed(&mut self, event: &ModifiersChangedEvent, cx: &mut Context<Self>) {
        self.number_rows(&event.modifiers, cx);
        self.recents_let_go(&event.modifiers, cx);
        if self
            .overlays
            .switcher
            .as_ref()
            .is_some_and(|switcher| !switcher.held.held(&event.modifiers))
        {
            self.end_switch(true, cx);
        }
    }

    pub fn switcher_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(switcher) = self.overlays.switcher.as_mut() else {
            return self.recents_key(&event.keystroke, cx);
        };
        let mut step = |by| {
            switcher.at = ui::list_picker::stepped(switcher.at, by, switcher.places.len());
            self.parts.redraw(&self.parts.finder, cx);
        };
        match event.keystroke.key.as_str() {
            "escape" => self.end_switch(false, cx),
            "enter" => self.end_switch(true, cx),
            "up" => step(-1),
            "down" => step(1),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn end_switch(&mut self, open: bool, cx: &mut Context<Self>) {
        let Some(switcher) = self.overlays.switcher.take() else {
            return;
        };
        if let Some(place) = switcher.places.get(switcher.at).filter(|_| open) {
            self.show_strip(place, cx);
        }
        self.parts.redraw(&self.parts.finder, cx);
        cx.notify();
    }

    /// Brings a project, or the terminals of no project, to the front.
    pub fn show_strip(&mut self, strip: &Strip, cx: &mut Context<Self>) {
        match strip {
            Strip::Project(project) => self.activate_project(project, cx),
            Strip::Terminals => self.target().call_typed::<call::ShowTerminals>(NoParams {}),
        }
    }
}

pub fn overlay(
    bench: &Workbench,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let switcher = bench.overlays.switcher.as_ref()?;
    let here = bench.place();
    let home = bench.home_at(&here);
    let folded = bench.folded_all();
    let rows = (switcher.places.iter().enumerate()).map(|(place, strip)| {
        let project = match strip {
            Strip::Project(id) => bench.projects().iter().find(|project| project.id == *id),
            Strip::Terminals => None,
        };
        let Some(project) = project else {
            let (icon, name) = match strip {
                Strip::Project(id) => (Icon::Folder, id.clone().into()),
                Strip::Terminals => (Icon::Terminal, t!("Terminals").into()),
            };
            return SwitchRow {
                place,
                mark: SwitchMark::Glyph(icon, None),
                name,
                detail: None,
                state: None,
            };
        };
        let (name, mark) = chief_of(bench, &here, project);
        let mark = match mark {
            PlaceMark::Org { .. } => SwitchMark::Drawn(mark.draw(SwitchMark::SIZE, cx)),
            PlaceMark::Icon(icon) => SwitchMark::Glyph(icon.unwrap_or(Icon::Folder), None),
            PlaceMark::Folder => SwitchMark::Glyph(Icon::Folder, None),
        };
        let its_own_folder = !project.space_home && !project.kept_by_sikemux();
        SwitchRow {
            place,
            mark,
            name,
            detail: its_own_folder.then(|| {
                let path = ui::path::tilde(&project.path.to_string_lossy(), home.as_deref());
                ui::path::middle(&path, PATH_MOST).into()
            }),
            state: state(bench, &folded, &here, &project.id, cx),
        }
    });
    let list = SwitchList {
        id: "switcher-places",
        title: t!("Projects").into(),
        key: "`".into(),
        held: switcher.held,
        at: switcher.at,
        following: &switcher.following,
        rows: rows.collect(),
    };
    let pick = |bench: &mut Workbench, place, cx: &mut Context<Workbench>| {
        if let Some(switcher) = bench.overlays.switcher.as_mut() {
            switcher.at = place;
        }
        bench.end_switch(true, cx);
    };
    Some(switch_list::overlay(list, pick, window, cx))
}

/// How the agents of `project` on `here` stand with those of its copies on other hosts. Another
/// clone on `here` has a row of its own.
fn state(
    bench: &Workbench,
    folded: &[Folded],
    here: &Place,
    project: &str,
    cx: &App,
) -> Option<SwitchState> {
    let is_it = |copy: &&HostCopy| copy.place == *here && copy.project == project;
    let row = (folded.iter()).find(|row| row.copies.iter().any(|copy| is_it(&copy)))?;
    let copies = (row.copies.iter()).filter(|copy| copy.place != *here || is_it(copy));
    let status = standing(bench, copies)?;
    Some(SwitchState {
        words: match status {
            AgentStatus::Blocked => Some(StateWords::NeedsYou),
            AgentStatus::Done => Some(StateWords::New),
            _ => None,
        },
        mark: ui::status_mark(&format!("switcher:{project}"), status, cx)?,
    })
}
