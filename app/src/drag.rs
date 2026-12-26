//! What can be dragged around the window, and what each place does with it
//! when it lands: projects and pinned chats reorder in the rails, files move between
//! folders or go to a chat or a terminal, and a chat from the agent rail opens beside
//! the one in front or goes to its composer as context.

use std::path::{Path, PathBuf};

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnimationExt, AnyElement, App, AppContext, Context, Div, Entity, ExternalPaths,
    InteractiveElement, IntoElement, ParentElement, Pixels, Point, Render, SharedString, Stateful,
    StatefulInteractiveElement, Styled, WeakEntity, Window,
};

use crate::theme::{Tokens, SPACE_1, SPACE_2H, TEXT_XS};
use crate::workbench::Workbench;

/// An item of a list on its way from one place in it to another, and how far the items it
/// passes slide aside to open the gap it drops into.
#[derive(Clone, Copy, PartialEq)]
struct Gap {
    from: usize,
    to: usize,
    size: f32,
}

impl Gap {
    /// How far the item at `index` slides to open the gap, while the drag goes on.
    fn shift(&self, index: usize) -> f32 {
        match () {
            _ if self.from < index && index <= self.to => -self.size,
            _ if self.to <= index && index < self.from => self.size,
            _ => 0.,
        }
    }

    /// How far the item at `index` would have slid had the gap opened past it, which is where
    /// it slides back from when the gap moves away.
    fn slid(&self, index: usize) -> f32 {
        match index.cmp(&self.from) {
            std::cmp::Ordering::Greater => -self.size,
            std::cmp::Ordering::Less => self.size,
            std::cmp::Ordering::Equal => 0.,
        }
    }
}

/// A pinned chat on its way to another place among the project's pinned chats.
#[derive(Clone, PartialEq)]
pub struct PinMove {
    /// The chat, as the core lists it.
    pub chat: String,
    pub from: usize,
    pub to: usize,
    pub height: f32,
}

impl PinMove {
    fn gap(&self) -> Gap {
        Gap {
            from: self.from,
            to: self.to,
            size: self.height,
        }
    }
}

/// How long the rows take to slide aside.
const SLIDE: std::time::Duration = std::time::Duration::from_millis(160);

#[derive(Clone)]
pub struct DraggedProject {
    pub id: String,
    pub label: SharedString,
}

#[derive(Clone)]
pub struct DraggedPath {
    pub path: PathBuf,
}

/// An agent's or a saved chat's row of the agent rail, which the stage opens or a composer takes
/// as context.
#[derive(Clone)]
pub struct DraggedChat {
    /// The agent's tab to open or split with, when this host has one.
    pub open: Option<String>,
    /// The agent holding the chat, and its name, when one does.
    pub agent: Option<(String, String)>,
    /// The saved chat, as the core lists it, once it has one.
    pub recent: Option<String>,
    pub pinned: bool,
    pub label: SharedString,
}

/// What follows the pointer while something is dragged: its name.
pub struct Ghost {
    label: SharedString,
}

impl Render for Ghost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Tokens::get(cx);
        div()
            .px(SPACE_2H)
            .py(SPACE_1)
            .rounded(crate::theme::radius_2())
            .border(crate::theme::border())
            .border_color(t.border)
            .bg(t.surface_overlay)
            .text_size(crate::theme::ui_text(TEXT_XS))
            .text_color(t.text_primary)
            .child(self.label.clone())
    }
}

pub(crate) fn ghost(label: SharedString, cx: &mut App) -> Entity<Ghost> {
    cx.new(|_| Ghost { label })
}

/// A row of the agent rail that drags out as its chat, when it names an agent this host's core
/// can reach or a chat saved here. The ghost it trails is kept, so a composer can say whose chat
/// it would take while the drag lasts.
pub fn chat(
    row: Stateful<Div>,
    dragged: DraggedChat,
    this: WeakEntity<Workbench>,
) -> Stateful<Div> {
    if dragged.open.is_none() && dragged.recent.is_none() {
        return row;
    }
    row.on_drag(dragged, move |dragged: &DraggedChat, _, _, cx| {
        let ghost = ghost(dragged.label.clone(), cx);
        let (held, dragged) = (ghost.downgrade(), dragged.clone());
        let _ = this.update(cx, |bench, _| {
            bench.chat_aim = None;
            bench.chat_drag = Some((held, dragged));
        });
        ghost
    })
}

/// The chat a row of the agent rail is dragging now, while its drag lasts.
pub fn dragged_chat(bench: &Workbench) -> Option<&DraggedChat> {
    let (ghost, chat) = bench.chat_drag.as_ref()?;
    ghost.upgrade().is_some().then_some(chat)
}

/// A pinned chat's row, which takes another pinned chat dragged over it: the rows between
/// slide aside to open the gap it drops into, and the drop moves it there.
pub fn pinned(
    row: AnyElement,
    chat: &str,
    index: usize,
    moving: Option<&PinMove>,
    this: &Entity<Workbench>,
) -> impl IntoElement {
    let lifted = moving.is_some_and(|moving| moving.chat == chat);
    let shift = moving.map_or(0., |moving| moving.gap().shift(index));
    let back = moving.map_or(0., |moving| moving.gap().slid(index));
    let slid = div()
        .when(lifted, |row| row.opacity(0.))
        .child(row)
        .with_animation(
            SharedString::from(format!("pin-slide-{chat}-{}", shift != 0.)),
            gpui_kit::Animation::new(SLIDE).with_easing(gpui_kit::ease_out_quint()),
            move |row, delta| {
                let from = if shift != 0. { 0. } else { back };
                row.relative().top(px(from + (shift - from) * delta))
            },
        );
    let (own, this) = (chat.to_owned(), this.clone());
    div()
        .id(SharedString::from(format!("drag-pin-{chat}")))
        .can_drop(|value, _, _| {
            value
                .downcast_ref::<DraggedChat>()
                .is_some_and(|dragged| dragged.pinned)
        })
        .on_drag_move::<DraggedChat>({
            let this = this.clone();
            move |event, _, cx| {
                if !event.bounds.contains(&event.event.position) {
                    return;
                }
                let Some(dragged) = event
                    .drag(cx)
                    .recent
                    .clone()
                    .filter(|_| event.drag(cx).pinned)
                else {
                    return;
                };
                let height = f32::from(event.bounds.size.height);
                let itself = own == dragged;
                this.update(cx, |bench, cx| {
                    pin_over(bench, dragged, index, itself, height, cx)
                });
            }
        })
        .on_drop(move |dropped: &DraggedChat, _, cx| {
            let Some(chat) = dropped.recent.clone() else {
                return;
            };
            this.update(cx, |bench, cx| {
                bench.pin_move = None;
                bench.move_pin(&chat, index);
                bench.parts.redraw(&bench.parts.agents, cx);
            })
        })
        .child(slid)
}

/// Notes the place among the pinned chats a dragged one is over, which the rows between slide
/// aside for.
fn pin_over(
    bench: &mut Workbench,
    chat: String,
    index: usize,
    itself: bool,
    height: f32,
    cx: &mut Context<Workbench>,
) {
    let Some(project) = bench.project().map(|project| project.id.clone()) else {
        return;
    };
    let Some(from) = bench
        .pinned_of(&project)
        .iter()
        .position(|pin| pin.id == chat)
    else {
        return;
    };
    let height = match (&bench.pin_move, itself) {
        (Some(moving), false) if moving.chat == chat => moving.height,
        _ => height,
    };
    let next = PinMove {
        chat,
        from,
        to: index,
        height,
    };
    if bench.pin_move.as_ref() != Some(&next) {
        bench.pin_move = Some(next);
        bench.parts.redraw(&bench.parts.agents, cx);
    }
}

/// A project's row in the rail that can be dragged to another place in the
/// list, and takes a project dropped on it, which goes where it is.
pub fn project(
    row: AnyElement,
    dragged: DraggedProject,
    this: &Entity<Workbench>,
    cx: &App,
) -> impl IntoElement {
    let t = Tokens::get(cx);
    let (target, this) = (dragged.id.clone(), this.clone());
    let hover = t.surface_hover;
    div()
        .id(SharedString::from(format!("drag-project-{}", dragged.id)))
        .on_drag(
            dragged,
            |dragged: &DraggedProject, _: Point<Pixels>, _, cx| ghost(dragged.label.clone(), cx),
        )
        .drag_over::<DraggedProject>(move |style, _, _, _| {
            style.bg(hover).rounded(crate::theme::radius_2())
        })
        .on_drop(move |dropped: &DraggedProject, _, cx| {
            let (id, target) = (dropped.id.clone(), target.clone());
            this.update(cx, |bench, cx| bench.drop_project(&id, &target, cx))
        })
        .child(row)
}

/// A row of the file tree that can be dragged onto a folder, a chat or a
/// terminal. A row takes a row dropped on it, which moves into its folder (the
/// row's own for a folder), and files dropped from outside, which are copied there.
pub fn tree_row(
    row: AnyElement,
    path: &Path,
    folder: bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let dragged = DraggedPath {
        path: path.to_owned(),
    };
    let draggable = div()
        .id(SharedString::from(format!("drag-file-{}", path.display())))
        .on_drag(dragged, |dragged: &DraggedPath, _: Point<Pixels>, _, cx| {
            ghost(
                SharedString::from(crate::ui::path::file_name(&dragged.path)),
                cx,
            )
        })
        .child(row);
    let into = match folder {
        true => Some(path),
        false => path.parent(),
    };
    let Some(into) = into else {
        return draggable.into_any_element();
    };
    lit_drops(draggable, into, this, cx)
}

/// The row of one of the project's own folders, which stays where it is and takes what is
/// dropped on it.
pub fn root_row(row: AnyElement, path: &Path, this: &Entity<Workbench>, cx: &App) -> AnyElement {
    let row = div()
        .id(SharedString::from(format!("root-{}", path.display())))
        .child(row);
    lit_drops(row, path, this, cx)
}

fn lit_drops(row: Stateful<Div>, into: &Path, this: &Entity<Workbench>, cx: &App) -> AnyElement {
    let hover = Tokens::get(cx).surface_hover;
    takes_drops(row, into.to_owned(), this.downgrade())
        .drag_over::<DraggedPath>(move |style, _, _, _| style.bg(hover))
        .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(hover))
        .into_any_element()
}

/// Moves tree rows dropped on `element` into `folder`, and copies files dropped from
/// outside into it.
pub fn takes_drops(
    element: Stateful<Div>,
    folder: PathBuf,
    bench: WeakEntity<Workbench>,
) -> Stateful<Div> {
    let (into, into_outside, outside) = (folder.clone(), folder.clone(), bench.clone());
    element
        .can_drop(
            move |value, _, _| match value.downcast_ref::<DraggedPath>() {
                Some(dragged) => {
                    !folder.starts_with(&dragged.path)
                        && dragged.path.parent() != Some(folder.as_path())
                }
                None => value.downcast_ref::<ExternalPaths>().is_some(),
            },
        )
        .on_drop(move |dropped: &DraggedPath, _, cx| {
            let (from, into) = (dropped.path.clone(), into.clone());
            let _ = bench.update(cx, |bench, cx| bench.move_entry(from, into, cx));
        })
        .on_drop(move |dropped: &ExternalPaths, _, cx| {
            let (from, into) = (dropped.paths().to_vec(), into_outside.clone());
            let _ = outside.update(cx, |bench, cx| bench.copy_in(from, into, cx));
        })
}
