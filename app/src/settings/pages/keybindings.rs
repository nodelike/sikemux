//! Every command's keys, and recording new ones.

use crate::ui::Clicks;
use sikemux_view::prefs::PreferenceChange;
use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use gpui_kit::component::input::InputState;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Animation, AnimationExt, AnyElement, App, AppContext, Context, Entity,
    InteractiveElement, IntoElement, Keystroke, ParentElement, SharedString, Styled, Subscription,
    Window,
};

use crate::icons::Icon;
use crate::keymap::{self, Keeps, Shortcut};
use crate::settings::index::Page::Keyboard;
use crate::settings::index::{row, section, Entry};
use crate::settings::rows;
use crate::settings::Settings;
use crate::theme::{self, Tokens, SPACE_1H, SPACE_2, SPACE_3, TEXT_2XS, TEXT_XS};
use crate::ui;
use crate::workbench::Workbench;

/// What a search finds on this page.
pub(in crate::settings) const ENTRIES: &[Entry] = &[
    section(
        Keyboard,
        "Shortcuts",
        "keybindings hotkeys keys keyboard remap shortcut workspace agents panes navigation browser terminal override",
    ),
    row(Keyboard, "Shortcuts", "Reset all", "reset all shortcuts restore defaults"),
    section(Keyboard, "Changed", "changed shortcuts reset to default"),
];

/// The filter, the command whose keys are being recorded, and what the last change did.
pub struct Fields {
    filter: Entity<InputState>,
    recording: Option<Recording>,
    message: Option<SharedString>,
    open: HashSet<&'static str>,
    _typing: Subscription,
}

/// A command waiting for its new keys, which reach it before any shortcut does.
struct Recording {
    id: &'static str,
    _keys: Subscription,
}

pub(super) fn make(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    let Some(shortcut) = super::change_pages(bench, cx, |pages, _| pages.shortcut.take()) else {
        return;
    };
    let jump = shortcut.and_then(|id| {
        keymap::shortcuts()
            .iter()
            .find(|shortcut| shortcut.id == id)
            .map(|shortcut| shortcut.label)
    });
    let filter = cx.new(|cx| {
        let mut input = InputState::new(window, cx).placeholder(t!("Filter by name or key"));
        if let Some(label) = jump {
            input.set_value(label, window, cx);
        }
        input
    });
    let typing = super::follow_typing(bench, &filter, cx);
    let fields = Fields {
        filter,
        recording: None,
        message: None,
        open: HashSet::new(),
        _typing: typing,
    };
    super::change_pages(bench, cx, |pages, _| pages.keybindings = Some(fields));
}

/// Changes the shortcuts page's filter and recording, and draws the pages again.
fn change_fields<R>(
    bench: &Workbench,
    cx: &mut App,
    change: impl FnOnce(&mut Fields, &mut Context<Settings>) -> R,
) -> Option<R> {
    super::change_form(bench, cx, |pages| pages.keybindings.as_mut(), change)
}

/// Changes the keys the person chose, in the core.
fn change(bench: &Workbench, edit: impl FnOnce(&mut BTreeMap<String, Option<String>>)) {
    let mut overrides = bench.preferences().keybinding_overrides.clone();
    edit(&mut overrides);
    crate::settings::set(bench, PreferenceChange::KeybindingOverrides(overrides));
}

fn say(bench: &mut Workbench, message: String, cx: &mut Context<Workbench>) {
    change_fields(bench, cx, |fields, _| fields.message = Some(message.into()));
}

fn stop(bench: &mut Workbench, message: String, cx: &mut Context<Workbench>) {
    change_fields(bench, cx, |fields, _| fields.recording = None);
    say(bench, message, cx);
}

fn record(bench: &mut Workbench, id: &'static str, cx: &mut Context<Workbench>) {
    let this = cx.entity().downgrade();
    let keys = cx.intercept_keystrokes(move |event, _, cx| {
        cx.stop_propagation();
        let keystroke = event.keystroke.clone();
        let _ = this.update(cx, |bench, cx| capture(bench, &keystroke, cx));
    });
    change_fields(bench, cx, |fields, _| {
        fields.recording = Some(Recording { id, _keys: keys })
    });
    say(
        bench,
        t!("Press a shortcut. Backspace clears it; Escape cancels.").into(),
        cx,
    );
}

fn keys_label(keys: Option<&str>) -> SharedString {
    keys.and_then(keymap::label)
        .unwrap_or_else(|| t!("Unassigned").into())
}

/// Every key a command runs by, as the filter reads them.
fn keys_text(keys: &[String]) -> String {
    match keys {
        [] => keys_label(None).to_string(),
        keys => keys
            .iter()
            .map(|keys| keys_label(Some(keys.as_str())).to_string())
            .collect::<Vec<_>>()
            .join(" "),
    }
}

/// Binds the recorded command to the keys pressed, unless they cannot take it.
fn capture(bench: &mut Workbench, keystroke: &Keystroke, cx: &mut Context<Workbench>) {
    let recording = super::state(bench, cx).and_then(|pages| pages.keybindings.as_ref());
    let Some(id) = recording.and_then(|fields| Some(fields.recording.as_ref()?.id)) else {
        return;
    };
    let Some(shortcut) = keymap::shortcuts()
        .iter()
        .find(|shortcut| shortcut.id == id)
    else {
        return;
    };
    match keystroke.key.as_str() {
        "escape" => return stop(bench, t!("Change cancelled.").into(), cx),
        "backspace" | "delete" => {
            change(bench, |overrides| {
                overrides.insert(id.to_owned(), None);
            });
            let name = crate::i18n::tr(shortcut.label);
            return stop(bench, t!("{name} is now unassigned.", name = name), cx);
        }
        _ => {}
    }
    let Some(keys) = keymap::spelling(keystroke) else {
        return;
    };
    let shown = keys_label(Some(&keys));
    if !keymap::has_modifier(&keys) {
        let which = match cfg!(target_os = "macos") {
            true => t!("Command, Control or Option"),
            false => t!("Control or Alt"),
        };
        return say(
            bench,
            t!(
                "Add {which}: Shift alone only changes what a key types.",
                which = which
            ),
            cx,
        );
    }
    if let Some(what) = keymap::reserved(&keys) {
        return say(
            bench,
            t!(
                "{keys} is {what}, which stays where it is.",
                keys = shown,
                what = crate::i18n::tr(what)
            ),
            cx,
        );
    }
    let overrides = bench.preferences().keybinding_overrides.clone();
    let taken = keymap::shortcuts()
        .iter()
        .find(|other| other.id != id && other.keys(&overrides).contains(&keys))
        .map(|other| other.label);
    if let Some(other) = taken {
        return say(
            bench,
            t!(
                "{keys} is already assigned to “{other}”.",
                keys = shown,
                other = crate::i18n::tr(other)
            ),
            cx,
        );
    }
    let kept = keymap::kept(&keys);
    change(bench, |overrides| {
        overrides.insert(id.to_owned(), Some(keys));
    });
    let name = crate::i18n::tr(shortcut.label);
    stop(
        bench,
        match kept {
            Some(Keeps::Typing) => t!(
                "{name} changed to {keys}. It stays with the terminal or text field while you type in one.",
                name = name,
                keys = shown
            ),
            Some(Keeps::Shell) => t!(
                "{name} changed to {keys}. It stays with the terminal while you type in one.",
                name = name,
                keys = shown
            ),
            None => t!("{name} changed to {keys}.", name = name, keys = shown),
        },
        cx,
    );
}

fn keycap(
    shortcut: &'static Shortcut,
    keys: Option<&str>,
    listening: bool,
    this: &Entity<Workbench>,
    t: &Tokens,
) -> AnyElement {
    let this = this.clone();
    let id = shortcut.id;
    let caret = div().child("_").with_animation(
        SharedString::from(format!("keycap-caret-{id}")),
        Animation::new(Duration::from_millis(800))
            .repeat()
            .with_max_fps(4.),
        |caret, delta| caret.opacity(if delta < 0.5 { 1. } else { 0. }),
    );
    div()
        .id(SharedString::from(format!("keycap-{id}")))
        .min_w(px(104.))
        .h(px(26.))
        .px(SPACE_2)
        .flex()
        .items_center()
        .justify_center()
        .border(crate::theme::border())
        .rounded(theme::radius_2())
        .font_family(theme::mono_font())
        .text_size(crate::theme::ui_text(TEXT_2XS))
        .cursor_pointer()
        .map(|cap| match (listening, keys.is_some()) {
            (true, _) => cap
                .border_color(t.border_selected)
                .bg(t.surface_selected)
                .text_color(t.accent)
                .child(div().flex().child(t!("press keys")).child(caret)),
            (false, filled) => cap
                .border_color(t.border)
                .bg(t.surface)
                .text_color(if filled {
                    t.text_primary
                } else {
                    t.text_tertiary
                })
                .hover(|style| style.border_color(t.border_strong))
                .child(keys_label(keys)),
        })
        .clicks(move |_, _, cx| this.update(cx, |bench, cx| record(bench, id, cx)))
        .into_any_element()
}

/// Puts `shortcut` back on its own keys.
fn restore(bench: &mut Workbench, shortcut: &'static Shortcut, cx: &mut Context<Workbench>) {
    change(bench, |overrides| {
        overrides.remove(shortcut.id);
    });
    let restored = keys_label(shortcut.default_keys().first().copied());
    say(
        bench,
        t!(
            "{name} restored to {keys}.",
            name = crate::i18n::tr(shortcut.label),
            keys = restored
        ),
        cx,
    );
}

fn restore_all(bench: &mut Workbench, changed: usize, cx: &mut Context<Workbench>) {
    let body = match changed {
        1 => t!("1 shortcut you changed goes back to its default.").to_owned(),
        count => t!(
            "{count} shortcuts you changed go back to their defaults.",
            count = count
        ),
    };
    bench.confirm(
        t!("Reset every shortcut?"),
        body,
        t!("Reset all"),
        true,
        |bench, yes, _, cx| {
            if yes {
                change(bench, BTreeMap::clear);
                change_fields(bench, cx, |fields, _| {
                    fields.recording = None;
                    fields.message = None;
                });
                bench.notify(crate::toast::success(t!("All shortcuts restored")), cx);
            }
        },
        cx,
    );
}

/// A shortcut's row: what it does, the keys it takes in a terminal, and its keycap.
fn shortcut_row(
    shortcut: &'static Shortcut,
    overrides: &BTreeMap<String, Option<String>>,
    recording: Option<&'static str>,
    reset: bool,
    this: &Entity<Workbench>,
    t: &Tokens,
    cx: &App,
) -> AnyElement {
    let keys = shortcut.keys(overrides);
    let in_terminal = keys.get(1).map(|keys| {
        div()
            .text_size(crate::theme::ui_text(TEXT_2XS))
            .text_color(t.text_tertiary)
            .child(t!(
                "{keys} in a terminal",
                keys = keys_label(Some(keys.as_str()))
            ))
    });
    let reset = reset.then(|| {
        let this = this.clone();
        let default = keys_label(shortcut.default_keys().first().copied());
        ui::Button::new(
            SharedString::from(format!("keycap-reset-{}", shortcut.id)),
            t!("Reset to {keys}", keys = default),
            ui::Variant::Ghost,
        )
        .sized(24., 8., 11.)
        .on_click(move |_, _, cx| this.update(cx, |bench, cx| restore(bench, shortcut, cx)))
    });
    rows::row_with(
        None,
        crate::i18n::tr(shortcut.label),
        Some(crate::i18n::tr(shortcut.detail).into()),
        div()
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .children(in_terminal)
            .children(reset)
            .child(keycap(
                shortcut,
                keys.first().map(String::as_str),
                recording == Some(shortcut.id),
                this,
                t,
            )),
        cx,
    )
    .into_any_element()
}

/// A category of shortcuts, folded until it is clicked open or the filter finds some in it.
fn group(
    category: &'static str,
    listed: Vec<AnyElement>,
    open: bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let count = listed.len();
    let head = {
        let this = this.clone();
        rows::row_with(
            None,
            crate::i18n::tr(category),
            Some(match count {
                1 => t!("1 shortcut").into(),
                count => t!("{count} shortcuts", count = count).into(),
            }),
            rows::chevron(format!("shortcut-fold-{category}"), open, cx),
            cx,
        )
        .id(SharedString::from(format!("shortcut-group-{category}")))
        .cursor_pointer()
        .clicks(move |_, _, cx| {
            this.update(cx, |bench, cx| {
                change_fields(bench, cx, |fields, _| {
                    if !fields.open.remove(category) {
                        fields.open.insert(category);
                    }
                });
            })
        })
    };
    div()
        .flex()
        .flex_col()
        .child(head)
        .when(open, |group| group.children(listed))
        .into_any_element()
}

pub fn render(
    bench: &Workbench,
    pages: &super::State,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> Vec<AnyElement> {
    let Some(fields) = &pages.keybindings else {
        return Vec::new();
    };
    let t = Tokens::get(cx).clone();
    let overrides = bench.preferences().keybinding_overrides.clone();
    let shortcuts = keymap::shortcuts();
    let query = fields.filter.read(cx).value().trim().to_lowercase();
    let filtering = !query.is_empty();
    let recording = fields.recording.as_ref().map(|recording| recording.id);
    let matches = |shortcut: &Shortcut| {
        !filtering
            || format!(
                "{} {} {}",
                crate::i18n::tr(shortcut.label),
                crate::i18n::tr(shortcut.detail),
                keys_text(&shortcut.keys(&overrides))
            )
            .to_lowercase()
            .contains(&query)
    };

    let filter = div()
        .pb(SPACE_3)
        .child(ui::Field::new(&fields.filter).icon(Icon::Search))
        .into_any_element();
    let message = fields.message.clone().map(|message| {
        div()
            .flex()
            .items_center()
            .gap(SPACE_2)
            .pb(SPACE_3)
            .text_size(crate::theme::ui_text(TEXT_XS))
            .text_color(t.text_secondary)
            .child(
                div()
                    .flex_none()
                    .size(px(6.))
                    .rounded_full()
                    .bg(if recording.is_some() {
                        t.accent
                    } else {
                        t.text_disabled
                    }),
            )
            .child(message)
            .into_any_element()
    });
    let yours = super::actions::yours(bench, &query, lit, this, cx);

    let changed: Vec<&'static Shortcut> = (shortcuts.iter())
        .filter(|shortcut| overrides.contains_key(shortcut.id))
        .collect();
    let changed_section =
        (!changed.is_empty() && !filtering).then(|| {
            rows::section(
                n!("Changed"),
                Some(changed.len().to_string().into()),
                None,
                lit("Changed"),
                div().children(changed.iter().map(|shortcut| {
                    shortcut_row(shortcut, &overrides, recording, true, this, &t, cx)
                })),
                cx,
            )
        });

    let mut matched = 0;
    let groups: Vec<AnyElement> = keymap::CATEGORIES
        .iter()
        .filter_map(|category| {
            let listed: Vec<AnyElement> = (shortcuts.iter())
                .filter(|shortcut| shortcut.category == *category && matches(shortcut))
                .map(|shortcut| {
                    let reset = overrides.contains_key(shortcut.id);
                    shortcut_row(shortcut, &overrides, recording, reset, this, &t, cx)
                })
                .collect();
            if listed.is_empty() {
                return None;
            }
            matched += listed.len();
            let open = filtering || fields.open.contains(category);
            Some(group(category, listed, open, this, cx))
        })
        .collect();
    let reset_all = (!changed.is_empty()).then(|| {
        let this = this.clone();
        let count = changed.len();
        ui::Button::new("keycap-reset-all", t!("Reset all"), ui::Variant::Ghost)
            .sized(24., 8., 11.)
            .on_click(move |_, _, cx| this.update(cx, |bench, cx| restore_all(bench, count, cx)))
            .into_any_element()
    });
    let shortcuts_section = (!groups.is_empty()).then(|| {
        rows::section_with(
            n!("Shortcuts"),
            Some(
                match filtering {
                    true => matched,
                    false => shortcuts.len(),
                }
                .to_string()
                .into(),
            ),
            reset_all,
            None,
            lit("Shortcuts"),
            div().children(groups),
            cx,
        )
    });
    let nothing = (filtering && yours.is_none() && shortcuts_section.is_none()).then(|| {
        rows::note(
            t!(
                "No shortcut or command matches “{query}”.",
                query = fields.filter.read(cx).value().trim()
            ),
            cx,
        )
    });
    let system = match cfg!(target_os = "macos") {
        true => t!("macOS keeps a few shortcuts for itself; those never reach Sikemux."),
        false => t!("Your desktop keeps a few shortcuts for itself; those never reach Sikemux."),
    };

    std::iter::once(filter)
        .chain(message)
        .chain(yours)
        .chain(changed_section)
        .chain(shortcuts_section)
        .chain(nothing)
        .chain(std::iter::once(rows::note(system, cx)))
        .collect()
}
