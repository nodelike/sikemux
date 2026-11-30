//! The agents Sikemux runs: which are installed and where, the accounts they start on, the
//! models they may use, their skills, and how chats behave.

use crate::ui::Clicks;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, AnyElement, App, Context, Entity, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled, Window,
};

use crate::settings::{Page, Settings, Sub};
use crate::workbench::Workbench;

pub(in crate::settings) mod accounts;
pub(in crate::settings) mod device;
pub(in crate::settings) mod providers;
pub(in crate::settings) mod sessions;
pub(in crate::settings) mod setup;
pub(in crate::settings) mod skills;

/// What the page keeps between frames, made the first time it shows.
pub struct Fields {
    sessions: sessions::Fields,
    device: device::Fields,
    setup: setup::Fields,
    providers: providers::Fields,
    skills: skills::Fields,
    /// The folded sections that are open, by name.
    unfolded: Vec<&'static str>,
}

pub(super) fn make(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    crate::accounts::read(bench, cx);
    let fields = Fields {
        sessions: sessions::Fields::new(bench, window, cx),
        device: device::Fields::new(bench, window, cx),
        setup: setup::Fields::new(window, cx),
        providers: providers::Fields::new(bench, window, cx),
        skills: skills::Fields::new(bench, window, cx),
        unfolded: Vec::new(),
    };
    super::change_pages(bench, cx, |pages, _| pages.agents = Some(fields));
    crate::agents::setup::read(bench, cx);
    sessions::read_names(bench, window, cx);
    device::read_simulator(bench, cx);
    providers::read(bench, cx);
    skills::read(bench, cx);
}

pub fn read_devices(bench: &Workbench, cx: &mut Context<Workbench>) {
    device::read_simulator(bench, cx);
}

pub fn read_providers(bench: &Workbench, cx: &mut Context<Workbench>) {
    providers::read(bench, cx);
}

/// Changes the agent pages' forms, and draws the pages again.
fn change_fields<R>(
    bench: &Workbench,
    cx: &mut App,
    change: impl FnOnce(&mut Fields, &mut Context<Settings>) -> R,
) -> Option<R> {
    super::change_form(bench, cx, |pages| pages.agents.as_mut(), change)
}

/// What the agent pages keep, while one is open.
fn fields<'a>(bench: &Workbench, cx: &'a App) -> Option<&'a Fields> {
    super::state(bench, cx)?.agents.as_ref()
}

/// A section that shows only its name and `hint` until opened. One a search led to opens.
fn fold(
    title: &'static str,
    hint: SharedString,
    open: bool,
    body: impl IntoElement,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let flash = lit(title);
    let open = open || flash;
    let this = this.clone();
    let toggle = div()
        .id(SharedString::from(format!("fold-{title}")))
        .cursor_pointer()
        .p(crate::theme::SPACE_1)
        .child(crate::settings::rows::chevron(
            format!("fold-chevron-{title}"),
            open,
            cx,
        ))
        .clicks(move |_, _, cx| {
            this.update(cx, |bench, cx| {
                change_fields(bench, cx, |fields, _| {
                    match fields.unfolded.iter().position(|name| *name == title) {
                        Some(at) => {
                            fields.unfolded.remove(at);
                        }
                        None => fields.unfolded.push(title),
                    }
                });
            })
        })
        .into_any_element();
    crate::settings::rows::section_with(
        title,
        (!open).then_some(hint),
        Some(toggle),
        None,
        flash,
        div().when(open, |shown| shown.child(body)),
        cx,
    )
}

pub fn render(
    bench: &Workbench,
    pages: &super::State,
    page: Page,
    sub: Option<Sub>,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> Vec<AnyElement> {
    let Some(fields) = &pages.agents else {
        return Vec::new();
    };
    let unfolded = |title: &str| fields.unfolded.contains(&title);
    match (page, sub) {
        (_, Some(Sub::Notch)) => device::notch(bench, &fields.device, lit, this, cx),
        (_, Some(Sub::AddModels)) => providers::add_models(bench, &fields.providers, lit, this, cx),
        (Page::Agents, _) => {
            let mut sections = vec![sessions::boundary(bench, lit, this, cx)];
            sections.extend(setup::render(
                bench,
                &fields.setup,
                unfolded(setup::MORE),
                lit,
                this,
                cx,
            ));
            sections.push(sessions::render(bench, &fields.sessions, lit, this, cx));
            sections.push(sessions::advanced(
                &fields.sessions,
                unfolded("Advanced"),
                lit,
                this,
                cx,
            ));
            sections
        }
        (Page::Skills, _) => vec![skills::render(&fields.skills, lit, this, cx)],
        (Page::Models, _) => {
            let mut sections = providers::render(bench, &fields.providers, lit, this, cx);
            sections.push(providers::helpers_section(&fields.providers, lit, cx));
            sections
        }
        (Page::Developer, _)
            if crate::settings::index::section_here(page, "Phones and simulators") =>
        {
            vec![device::simulators(bench, &fields.device, lit, this, cx)]
        }
        _ => Vec::new(),
    }
}

/// Whether the helper's dropdowns on `page` were made for another helper than the one chosen.
pub(super) fn stale(fields: &Fields, page: Page) -> bool {
    matches!(page, Page::Agents | Page::Models) && providers::stale(&fields.providers)
}

/// The box adding a key to an org's vault, over the page.
pub(super) fn dialogs(
    bench: &Workbench,
    this: &Entity<Workbench>,
    cx: &mut App,
) -> Option<AnyElement> {
    providers::org_dialog(bench, this, cx)
}

pub(crate) use accounts::dialog as account_dialog;
pub(super) use device::{dictation, notch_nav, notch_sound};
pub(super) use providers::{add_models_action, rebuild_choices};
