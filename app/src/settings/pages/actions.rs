//! Shell commands the person adds beside the built-in ones, and the sheet that writes one.

use std::rc::Rc;

use crate::ui::Clicks;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{InputState, Textarea, TextareaState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Anchor, AnyElement, App, AppContext, Context, Entity, FontWeight, InteractiveElement,
    IntoElement, ParentElement, SharedString, Styled, Subscription, Window,
};
use sikemux_view::prefs::PreferenceChange;
use sikemux_view::prefs::{CustomCommand, CustomCommandPlacement};

use crate::icons::Icon;
use crate::settings::index::Page::Keyboard;
use crate::settings::index::{row, section, Entry};
use crate::settings::rows;
use crate::settings::Settings;
use crate::theme::{
    self, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_3, SPACE_4, TEXT_2XS, TEXT_2XS_H, TEXT_XS,
};
use crate::ui::{self, dialog, MenuRow};
use crate::workbench::Workbench;

/// What a search finds on this page.
pub(in crate::settings) const ENTRIES: &[Entry] = &[
    section(
        Keyboard,
        "Your commands",
        "your actions custom actions commands scripts deck yours shell",
    ),
    row(
        Keyboard,
        "Your commands",
        "New command",
        "new action add create shell command name description",
    ),
    row(
        Keyboard,
        "Your commands",
        "Where it opens",
        "where output lands placement terminal split popup background replace output",
    ),
    row(
        Keyboard,
        "Your commands",
        "Only offer it in",
        "contexts project command ssh remote host",
    ),
];

/// The kinds of tab a command can be offered in, and what the sheet calls each.
const CONTEXTS: [(&str, &str); 3] = [
    ("project", n!("A project")),
    ("command", n!("A running command")),
    ("ssh", n!("A remote host (SSH)")),
];

const PLACEMENTS: [(CustomCommandPlacement, Icon, &str); 5] = [
    (
        CustomCommandPlacement::Terminal,
        Icon::Terminal,
        n!("Terminal"),
    ),
    (CustomCommandPlacement::Split, Icon::PanelRight, n!("Split")),
    (CustomCommandPlacement::Popup, Icon::Window, n!("Popup")),
    (
        CustomCommandPlacement::Background,
        Icon::Bolt,
        n!("Background"),
    ),
    (
        CustomCommandPlacement::Replace,
        Icon::Replace,
        n!("Replace pane"),
    ),
];

/// The command being written in the sheet: a saved one being changed, or a new one.
pub struct Fields {
    id: String,
    title: Entity<InputState>,
    detail: Entity<InputState>,
    command: Entity<TextareaState>,
    placement: CustomCommandPlacement,
    contexts: Vec<String>,
    open: bool,
    more: bool,
    _typing: Vec<Subscription>,
}

fn new_id() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    format!("command-{now:x}")
}

pub(super) fn make(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    let title = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Deploy staging")));
    let detail = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Shown under its name")));
    let command =
        cx.new(|cx| TextareaState::new(window, cx).placeholder(t!("./scripts/deploy.sh staging")));
    let typing = vec![
        super::follow_typing(bench, &title, cx),
        super::follow_typing(bench, &detail, cx),
        super::follow_typing(bench, &command, cx),
    ];
    let fields = Fields {
        id: new_id(),
        title,
        detail,
        command,
        placement: CustomCommandPlacement::Terminal,
        contexts: Vec::new(),
        open: false,
        more: false,
        _typing: typing,
    };
    super::change_pages(bench, cx, |pages, _| pages.actions = Some(fields));
}

/// Changes the command being written, and draws the pages again.
fn change_fields<R>(
    bench: &Workbench,
    cx: &mut App,
    change: impl FnOnce(&mut Fields, &mut Context<Settings>) -> R,
) -> Option<R> {
    super::change_form(bench, cx, |pages| pages.actions.as_mut(), change)
}

/// Opens the sheet on `command`, or on an empty one for a new command.
fn open(
    bench: &mut Workbench,
    command: Option<CustomCommand>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let command = command.unwrap_or_else(|| CustomCommand {
        id: new_id(),
        title: String::new(),
        detail: String::new(),
        command: String::new(),
        contexts: Vec::new(),
        placement: CustomCommandPlacement::Terminal,
    });
    change_fields(bench, cx, |fields, cx| {
        fields.more = !command.detail.is_empty() || !command.contexts.is_empty();
        fields.title.update(cx, |input, cx| {
            input.set_value(command.title, window, cx);
            input.focus(window, cx);
        });
        fields
            .detail
            .update(cx, |input, cx| input.set_value(command.detail, window, cx));
        fields
            .command
            .update(cx, |input, cx| input.set_value(command.command, window, cx));
        fields.id = command.id;
        fields.placement = command.placement;
        fields.contexts = command.contexts;
        fields.open = true;
    });
}

fn close(bench: &Workbench, cx: &mut App) {
    change_fields(bench, cx, |fields, _| fields.open = false);
}

/// Changes the person's commands in the core.
fn change(bench: &Workbench, edit: impl FnOnce(&mut Vec<CustomCommand>)) {
    let mut commands = bench.preferences().custom_commands.clone();
    edit(&mut commands);
    crate::settings::set(bench, PreferenceChange::CustomCommands(commands));
}

fn save(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let Some(fields) = super::state(bench, cx).and_then(|pages| pages.actions.as_ref()) else {
        return;
    };
    let command = CustomCommand {
        id: fields.id.clone(),
        title: fields.title.read(cx).value().trim().to_owned(),
        detail: fields.detail.read(cx).value().trim().to_owned(),
        command: fields.command.read(cx).value().to_string(),
        contexts: fields.contexts.clone(),
        placement: fields.placement,
    };
    if command.title.is_empty() || command.command.trim().is_empty() {
        return;
    }
    let saved = (bench.preferences().custom_commands.iter()).any(|saved| saved.id == command.id);
    change(bench, |commands| {
        match commands.iter_mut().find(|saved| saved.id == command.id) {
            Some(saved) => *saved = command,
            None => commands.push(command),
        }
    });
    close(bench, cx);
    bench.notify(
        crate::toast::success(if saved {
            t!("Saved")
        } else {
            t!("Command created")
        }),
        cx,
    );
}

fn delete(bench: &mut Workbench, command: &CustomCommand, cx: &mut Context<Workbench>) {
    change(bench, |commands| {
        commands.retain(|saved| saved.id != command.id)
    });
    bench.notify(
        crate::toast::success(t!("{name} deleted", name = command.title)),
        cx,
    );
}

/// Where a command's output goes, as its row says it.
fn opens_in(placement: CustomCommandPlacement) -> &'static str {
    match placement {
        CustomCommandPlacement::Terminal => t!("Opens in a terminal"),
        CustomCommandPlacement::Split => t!("Opens in a split"),
        CustomCommandPlacement::Popup => t!("Opens in a popup"),
        CustomCommandPlacement::Background => t!("Runs in the background"),
        CustomCommandPlacement::Replace => t!("Opens in place of the pane"),
    }
}

/// The square mark at the start of a row.
pub(super) fn tile(icon: Icon, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    ui::mark_box(28., ui::icon(icon, 15.))
        .rounded(theme::radius_2())
        .bg(t.surface_raised)
        .border(theme::border())
        .border_color(t.border)
        .text_color(t.text_secondary)
        .into_any_element()
}

/// A quiet word about a row, in a pill.
fn tag(text: &'static str, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .flex_none()
        .px(SPACE_1H)
        .py(px(1.))
        .rounded(theme::radius_1())
        .border(theme::border())
        .border_color(t.border)
        .bg(t.surface_raised)
        .text_size(theme::ui_text(TEXT_2XS))
        .text_color(t.text_secondary)
        .child(text)
        .into_any_element()
}

fn new_command(id: &'static str, this: &Entity<Workbench>) -> ui::Button {
    let this = this.clone();
    ui::Button::new(id, t!("New command"), ui::Variant::Outline)
        .icon(Icon::Plus)
        .on_click(move |_, window, cx| this.update(cx, |bench, cx| open(bench, None, window, cx)))
}

fn command_row(command: &CustomCommand, this: &Entity<Workbench>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let line = div()
        .truncate()
        .font_family(theme::mono_font())
        .text_size(theme::ui_text(TEXT_2XS_H))
        .text_color(t.text_tertiary)
        .child(
            command
                .command
                .lines()
                .next()
                .unwrap_or_default()
                .to_owned(),
        )
        .into_any_element();
    let menu = {
        let (this, command) = (this.clone(), command.clone());
        ui::menu_button(
            SharedString::from(format!("command-menu-{}", command.id)),
            Anchor::BottomRight,
            ui::IconButton::new(
                SharedString::from(format!("command-more-{}", command.id)),
                Icon::More,
                t!("More"),
            ),
            move |popup, _, cx| {
                let (edit_this, edited) = (this.clone(), command.clone());
                let (delete_this, deleted) = (this.clone(), command.clone());
                popup
                    .item(
                        MenuRow::new(t!("Edit…"))
                            .icon(Icon::Pencil)
                            .item(cx)
                            .on_click(move |_, window, cx| {
                                let edited = edited.clone();
                                edit_this
                                    .update(cx, |bench, cx| open(bench, Some(edited), window, cx))
                            }),
                    )
                    .separator()
                    .item(
                        MenuRow::new(t!("Delete"))
                            .icon(Icon::Trash)
                            .danger(true)
                            .item(cx)
                            .on_click(move |_, _, cx| {
                                delete_this.update(cx, |bench, cx| delete(bench, &deleted, cx))
                            }),
                    )
            },
        )
    };
    let controls = div()
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .child(tag(opens_in(command.placement), cx))
        .child(menu);
    rows::row_parts(
        Some(tile(Icon::Terminal, cx)),
        command.title.clone(),
        Some(line),
        controls,
        cx,
    )
    .into_any_element()
}

/// What Your commands shows before there is one.
fn no_commands(this: &Entity<Workbench>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(SPACE_2)
        .px(SPACE_4)
        .pt(px(26.))
        .pb(px(28.))
        .child(tile(Icon::Terminal, cx))
        .child(
            div()
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(t.text_secondary)
                .child(t!(
                    "A command of yours sits beside the built-in ones in the command deck."
                )),
        )
        .child(
            div()
                .pt(SPACE_1H)
                .child(new_command("command-new-first", this)),
        )
        .into_any_element()
}

/// Your commands, those `query` finds while the page is filtered; nothing when none is.
pub(super) fn yours(
    bench: &Workbench,
    query: &str,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> Option<AnyElement> {
    let commands = &bench.preferences().custom_commands;
    let shown: Vec<&CustomCommand> = (commands.iter())
        .filter(|command| {
            format!("{} {}", command.title, command.command)
                .to_lowercase()
                .contains(query)
        })
        .collect();
    let body = match (commands.is_empty(), shown.is_empty(), query.is_empty()) {
        (true, _, true) => no_commands(this, cx),
        (_, true, _) => return None,
        _ => div()
            .children(shown.iter().map(|command| command_row(command, this, cx)))
            .into_any_element(),
    };
    Some(rows::section_with(
        n!("Your commands"),
        (!commands.is_empty()).then(|| shown.len().to_string().into()),
        (!commands.is_empty()).then(|| new_command("command-new", this).into_any_element()),
        None,
        lit("Your commands"),
        body,
        cx,
    ))
}

/// A field's name over it in the sheet, with a quiet line under it.
fn labelled(
    name: &'static str,
    control: impl IntoElement,
    small: Option<&'static str>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .flex()
        .flex_col()
        .gap(SPACE_1H)
        .child(ui::text(name, TEXT_XS, FontWeight::MEDIUM).text_color(t.text_secondary))
        .child(control)
        .children(small.map(|small| {
            div()
                .text_size(theme::ui_text(TEXT_2XS))
                .text_color(t.text_tertiary)
                .child(small)
        }))
        .into_any_element()
}

/// The sheet that writes a command, while it is open.
pub(super) fn dialog(
    bench: &Workbench,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let fields = super::state(bench, cx)?.actions.as_ref()?;
    if !fields.open {
        return None;
    }
    let t = Tokens::get(cx).clone();
    let editing = (bench.preferences().custom_commands.iter())
        .find(|command| command.id == fields.id)
        .map(|command| command.title.clone());

    let runs = div()
        .border(theme::border())
        .border_color(t.border_strong)
        .rounded(theme::radius_2())
        .bg(t.surface_sunken)
        .font_family(theme::mono_font())
        .text_size(theme::ui_text(TEXT_XS))
        .child(Textarea::new(&fields.command).h(px(64.)).bordered(false));
    let placement = {
        let this = this.clone();
        ui::Segmented::new(
            "command-placement",
            PLACEMENTS
                .iter()
                .map(|(_, icon, name)| (*icon, SharedString::from(crate::i18n::tr(name))))
                .collect(),
            (PLACEMENTS.iter())
                .position(|(each, _, _)| *each == fields.placement)
                .unwrap_or(0),
        )
        .on_select(move |chosen, _, cx| {
            let Some(&(placement, ..)) = PLACEMENTS.get(*chosen) else {
                return;
            };
            this.update(cx, |bench, cx| {
                change_fields(bench, cx, |fields, _| fields.placement = placement)
            });
        })
    };
    let more = fields.more;
    let fold = {
        let this = this.clone();
        div()
            .id("command-more-options")
            .flex()
            .items_center()
            .gap(SPACE_1)
            .cursor_pointer()
            .text_size(theme::ui_text(TEXT_XS))
            .text_color(t.text_secondary)
            .hover(|style| style.text_color(t.text_primary))
            .child(rows::chevron("command-more-options-chevron", more, cx))
            .child(t!("More options"))
            .clicks(move |_, _, cx| {
                this.update(cx, |bench, cx| {
                    change_fields(bench, cx, |fields, _| fields.more = !fields.more);
                })
            })
    };
    let contexts = div()
        .flex()
        .flex_wrap()
        .gap(SPACE_4)
        .children(CONTEXTS.iter().map(|(context, name)| {
            let this = this.clone();
            let context = *context;
            Checkbox::new(SharedString::from(format!("command-context-{context}")))
                .label(crate::i18n::tr(name))
                .checked(fields.contexts.iter().any(|chosen| chosen == context))
                .on_click(move |on: &bool, _, cx| {
                    let on = *on;
                    this.update(cx, |bench, cx| {
                        change_fields(bench, cx, |fields, _| {
                            fields.contexts.retain(|chosen| chosen != context);
                            if on {
                                fields.contexts.push(context.to_owned());
                            }
                        })
                    });
                })
        }));
    let body = dialog::marked_body()
        .pt(SPACE_3)
        .gap(SPACE_3)
        .child(dialog::field(t!("Name"), &fields.title, false, cx))
        .child(labelled(
            t!("What it runs"),
            runs,
            Some(t!("Runs in the current tab's folder, as if you typed it.")),
            cx,
        ))
        .child(labelled(
            t!("Where it opens"),
            div().child(placement),
            None,
            cx,
        ))
        .child(fold)
        .when(more, |body| {
            body.child(dialog::field(t!("Description"), &fields.detail, false, cx))
                .child(labelled(
                    t!("Only offer it in"),
                    contexts,
                    Some(t!("Untick all to offer it everywhere.")),
                    cx,
                ))
        })
        .into_any_element();

    let ready = !fields.title.read(cx).value().trim().is_empty()
        && !fields.command.read(cx).value().trim().is_empty();
    let (saving, closing) = (this.clone(), this.clone());
    let yes: dialog::Answer = Rc::new(move |_, cx| saving.update(cx, save));
    let cancel: dialog::Answer =
        Rc::new(move |_, cx| closing.update(cx, |bench, cx| close(bench, cx)));
    let foot = dialog::hinted_foot(dialog::escape(t!("cancel"), cx), cx)
        .child(dialog::button(
            "command-cancel",
            t!("Cancel").into(),
            None,
            cancel.clone(),
            cx,
        ))
        .child(
            dialog::button(
                "command-save",
                match editing {
                    Some(_) => t!("Save"),
                    None => t!("Create command"),
                }
                .into(),
                Some(t.accent),
                yes.clone(),
                cx,
            )
            .disabled(!ready),
        );
    let (tile, title): (Icon, SharedString) = match editing {
        Some(name) => (Icon::Pencil, t!("Edit {name}", name = name).into()),
        None => (Icon::Plus, t!("New command").into()),
    };
    Some(dialog::marked_sheet(tile, title, body, foot, yes, cancel, cx).into_any_element())
}
