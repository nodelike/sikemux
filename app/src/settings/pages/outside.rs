//! Apps outside Sikemux that use its chats through MCP: the address to give them, how to add
//! it to Claude Code and Codex, and the apps let in, to remove.

use gpui_kit::base::Popover;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, ClipboardItem, Entity, FontWeight, IntoElement, ParentElement,
    SharedString, Styled,
};
use gpui_kit::{Anchor, Div};
use sikemux_calls::call;
use sikemux_calls::outside::{OutsideChange, OutsideClient, Via};
use sikemux_wire::protocol::DeviceAccess;

use crate::icons::Icon;
use crate::settings::index::Page::Developer;
use crate::settings::index::{row, section, Entry};
use crate::settings::rows;
use crate::theme::{
    self, Tokens, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, TEXT_2XS, TEXT_SM, TEXT_XS,
};
use crate::ui::{self, Tone};
use crate::workbench::Workbench;

pub(in crate::settings) const ENTRIES: &[Entry] = &[
    section(
        Developer,
        "Other apps",
        "developer outside apps mcp claude code codex cursor chatgpt oauth",
    ),
    row(
        Developer,
        "Other apps",
        "Sikemux MCP server",
        "mcp server running stopped tools",
    ),
    row(
        Developer,
        "Other apps",
        "Address",
        "endpoint url address mcp copy",
    ),
    row(
        Developer,
        "Other apps",
        "Connect app",
        "add to an app claude mcp add codex mcp add login connect command",
    ),
    row(
        Developer,
        "Other apps",
        "Signed-in apps",
        "allowed apps signed in revoke remove access full control watch only",
    ),
];

const FALLBACK_URL: &str = "http://127.0.0.1:47731/mcp";

fn copy(this: &Entity<Workbench>, id: &str, label: &'static str, text: String) -> ui::IconButton {
    let copying = this.clone();
    ui::IconButton::new(
        SharedString::from(format!("outside-copy-{id}")),
        Icon::Copy,
        label,
    )
    .on_click(move |_, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        copying.update(cx, |bench, cx| {
            bench.notify(crate::toast::success(t!("Copied")), cx)
        });
    })
}

fn about(client: &OutsideClient) -> SharedString {
    let from = match (&client.via, &client.redirect) {
        (Via::Cli, _) => "sikemux chat".to_owned(),
        (Via::Mcp, Some(redirect)) => t!("MCP through {redirect}", redirect = redirect),
        (Via::Mcp, None) => "MCP".to_owned(),
    };
    let used = match client.last_used {
        Some(at) => t!("Used {ago}", ago = crate::ui::time::ago(at)),
        None => t!("Not used yet").to_owned(),
    };
    format!("{used} · {from}").into()
}

fn access(client: &OutsideClient) -> &'static str {
    match client.access {
        DeviceAccess::Full => t!("Full control"),
        DeviceAccess::Watch => t!("Watch only"),
    }
}

fn tile(icon: Icon, cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .flex_none()
        .size(px(28.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme::radius_2())
        .bg(t.surface_raised)
        .border(crate::theme::border())
        .border_color(t.border)
        .child(ui::picture(icon, 15., t.text_primary))
}

fn lead(tone: Tone, icon: Icon, cx: &App) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(SPACE_2H)
        .child(ui::dot(tone, cx))
        .child(tile(icon, cx))
        .into_any_element()
}

fn code_block(text: String, cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .min_w_0()
        .px(SPACE_2H)
        .py(SPACE_1H)
        .rounded(theme::radius_2())
        .bg(t.surface_sunken)
        .border(crate::theme::border())
        .border_color(t.border)
        .font_family(theme::mono_font())
        .text_size(theme::ui_text(TEXT_2XS))
        .line_height(theme::ui_text(17.))
        .text_color(t.text_primary)
        .whitespace_normal()
        .child(text)
}

fn remove(client: &OutsideClient, this: &Entity<Workbench>) -> AnyElement {
    let (removing, id, name) = (this.clone(), client.id.clone(), client.name.clone());
    ui::Button::new(
        SharedString::from(format!("outside-remove-{}", client.id)),
        t!("Remove"),
        ui::Variant::Ghost,
    )
    .on_click(move |_, _, cx| {
        let id = id.clone();
        let name = name.clone();
        removing.update(cx, |bench, cx| {
            let asked = crate::core::Target::here(&bench.asks)
                .request_typed::<call::ChangeOutside>(OutsideChange { id, access: None });
            bench.report(
                asked,
                t!("Could not remove app"),
                move |bench, _, cx| {
                    bench.notify(crate::toast::success(t!("{name} removed", name = name)), cx);
                },
                cx,
            );
        })
    })
    .into_any_element()
}

pub fn render(
    bench: &Workbench,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> Vec<AnyElement> {
    let t = Tokens::get(cx).clone();
    let outside = bench.reads.outside.as_ref();
    let url = outside.and_then(|outside| outside.url.clone());
    let error = outside.and_then(|outside| outside.error.clone());
    let (tone, state): (Tone, SharedString) = match (&url, &error) {
        (Some(_), _) => (
            Tone::Ok,
            t!("Running. Other apps on this host can work with your chats.").into(),
        ),
        (None, Some(error)) => (Tone::Failed, t!("Stopped: {error}", error = error).into()),
        (None, None) => (Tone::Pending, t!("Starting…").into()),
    };
    let address = url.clone().map(|url| {
        div()
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .child(code_block(url.clone(), cx))
            .child(copy(this, "url", t!("Copy address"), url))
    });
    let server = rows::row_parts(
        Some(lead(tone, Icon::Plug, cx)),
        div()
            .font_weight(FontWeight::MEDIUM)
            .child(t!("Sikemux MCP server")),
        Some(rows::about_line(state, t.text_tertiary)),
        div().children(address),
        cx,
    );
    let clients = outside
        .map(|outside| outside.clients.as_slice())
        .unwrap_or_default();
    let apps = clients.iter().map(|client| {
        rows::row_keeping_control(
            Some(lead(Tone::Ok, Icon::Terminal, cx)),
            client.name.clone(),
            Some(about(client)),
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(
                    div()
                        .text_size(theme::ui_text(TEXT_XS))
                        .text_color(t.text_tertiary)
                        .child(access(client)),
                )
                .child(remove(client, this)),
            cx,
        )
    });
    let body = div()
        .flex()
        .flex_col()
        .child(server)
        .children(apps)
        .when(clients.is_empty(), |body| {
            body.child(rows::note(
                t!("No app has signed in yet. When one does, Sikemux asks you whether to let it in."),
                cx,
            ))
        });
    let shown_url = url.unwrap_or_else(|| FALLBACK_URL.into());
    vec![rows::section_with(
        n!("Other apps"),
        None,
        Some(connect_app(shown_url, this)),
        Some(t!("Sikemux asks you before any app signs in. A sign-in lasts 30 days; removing an app cuts it off at once.").into()),
        lit("Other apps"),
        body,
        cx,
    )]
}

/// "Connect app" on the section's heading, opening the commands that add Sikemux to an app.
fn connect_app(url: String, this: &Entity<Workbench>) -> AnyElement {
    let this = this.clone();
    Popover::new("outside-connect-app")
        .anchor(Anchor::TopRight)
        .offset(SPACE_1H)
        .trigger_with(|_, _, _| {
            ui::Button::new(
                "outside-connect-app",
                t!("Connect app"),
                ui::Variant::Outline,
            )
            .icon(Icon::Plus)
            .into_any_element()
        })
        .content(move |_, _, cx| connect_float(&url, &this, cx))
        .into_any_element()
}

fn connect_float(url: &str, this: &Entity<Workbench>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let step =
        |who: &'static str, hint: Option<&'static str>, commands: Vec<(&'static str, String)>| {
            div()
                .flex()
                .flex_col()
                .gap(SPACE_1H)
                .child(
                    div()
                        .text_size(theme::ui_text(TEXT_SM))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(who),
                )
                .children(commands.into_iter().map(|(id, command)| {
                    div()
                        .flex()
                        .items_start()
                        .gap(SPACE_1H)
                        .child(code_block(command.clone(), cx).flex_1())
                        .child(copy(this, id, t!("Copy command"), command))
                }))
                .children(hint.map(|hint| {
                    div()
                        .text_size(theme::ui_text(TEXT_2XS))
                        .text_color(t.text_tertiary)
                        .child(hint)
                }))
        };
    ui::float(cx)
        .w(px(440.))
        .p(SPACE_3)
        .flex()
        .flex_col()
        .gap(SPACE_3)
        .child(step(
            "Claude Code",
            Some(t!("Then run /mcp inside Claude Code to sign in.")),
            vec![(
                "claude",
                format!("claude mcp add --transport http sikemux {url}"),
            )],
        ))
        .child(step(
            "Codex",
            None,
            vec![
                ("codex", format!("codex mcp add sikemux --url {url}")),
                ("codex-login", "codex mcp login sikemux".into()),
            ],
        ))
        .child(step(
            t!("Any other app"),
            Some(t!(
                "Add a remote MCP server that signs in with OAuth, and give it this address."
            )),
            vec![("other", url.to_owned())],
        ))
        .into_any_element()
}
