use std::rc::Rc;

use base64::Engine;
use gpui_kit::{div, px, AnyElement, Context, FontWeight, IntoElement, ParentElement, Styled};
use sikemux_calls::call;
use sikemux_calls::themes::ThemePaletteParams;
use sikemux_view::theme::Theme;
use url::{form_urlencoded, Url};

use crate::core::Target;
use crate::icons::Icon;
use crate::theme::{self, radius_2, Tokens, SPACE_1, SPACE_2, SPACE_3, TEXT_2XS, TEXT_SM, TEXT_XS};
use crate::toast;
use crate::ui::dialog;
use crate::workbench::Workbench;

pub const EDITOR_URL: &str = "https://sikemux.com/themes";

const MAX_EDITOR_HASH_BYTES: usize = 8 * 1024;
const MAX_LINK_ENCODED_BYTES: usize = 32 * 1024;
const MAX_LINK_JSON_BYTES: usize = 24 * 1024;

pub struct Installing {
    theme: Theme,
    working: bool,
}

pub fn new_id() -> String {
    let now = chrono::Utc::now().timestamp_millis();
    format!("custom-{now:x}")
}

pub fn editor_preset_url(id: &str) -> String {
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("preset", id)
        .finish();
    format!("{EDITOR_URL}?{query}")
}

pub fn editor_theme_url(theme: &Theme) -> String {
    let Ok(bytes) = serde_json::to_vec(theme) else {
        return EDITOR_URL.to_owned();
    };
    let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
    if encoded.len() > MAX_EDITOR_HASH_BYTES {
        return EDITOR_URL.to_owned();
    }
    format!("{EDITOR_URL}#t={encoded}")
}

/// Parses and validates a `sikemux://theme?data=<base64url>` link.
/// Returns `None` for any link that is not `sikemux://theme`.
pub fn link(link: &str) -> Option<Result<Theme, String>> {
    let url = Url::parse(link).ok()?;
    if url.scheme() != "sikemux" || url.host_str() != Some("theme") {
        return None;
    }
    Some(decode_link(&url))
}

fn decode_link(url: &Url) -> Result<Theme, String> {
    let data = url
        .query_pairs()
        .find(|(key, _)| key == "data")
        .map(|(_, value)| value)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| t!("missing theme data").to_owned())?;
    if data.len() > MAX_LINK_ENCODED_BYTES {
        return Err(t!("theme link is too large").to_owned());
    }
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(data.trim_end_matches('='))
        .map_err(|_| t!("theme data isn't valid base64url").to_owned())?;
    if bytes.len() > MAX_LINK_JSON_BYTES {
        return Err(t!("theme payload is too large").to_owned());
    }
    let json =
        String::from_utf8(bytes).map_err(|_| t!("theme data isn't valid UTF-8").to_owned())?;
    validate_json(&json)
}

fn validate_json(json: &str) -> Result<Theme, String> {
    let mut theme: Theme = serde_json::from_str::<serde_json::Value>(json)
        .and_then(serde_json::from_value)
        .map_err(|_| t!("not a valid Sikemux theme").to_owned())?;
    theme.name = theme.name.trim().to_owned();
    if theme.name.chars().any(char::is_control) {
        return Err(t!("theme name has invalid characters").to_owned());
    }
    theme.id = new_id();
    let (theme, _) = sikemux_corekit::themes::checked(theme)?;
    sikemux_corekit::themes::ink_reads(&theme)?;
    Ok(theme)
}

impl Workbench {
    pub fn offer_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.overlays.installing_theme = Some(Installing {
            theme,
            working: false,
        });
        cx.notify();
    }

    fn close_theme_install(&mut self, cx: &mut Context<Self>) {
        self.overlays.installing_theme = None;
        cx.notify();
    }

    fn apply_offered_theme(&mut self, cx: &mut Context<Self>) {
        let Some(installing) = self.overlays.installing_theme.as_mut() else {
            return;
        };
        if installing.working {
            return;
        }
        installing.working = true;
        let mut theme = installing.theme.clone();
        theme.id = new_id();
        let name = theme.name.clone();
        cx.notify();
        let saved =
            Target::here(&self.asks).request_typed::<call::SaveTheme>(ThemePaletteParams { theme });
        cx.spawn(async move |bench, cx| {
            let answer = saved.await;
            let _ = bench.update(cx, |bench, cx| {
                bench.overlays.installing_theme = None;
                match answer {
                    Ok(()) => {
                        bench.notify(toast::success(t!("Now wearing {name}", name = name)), cx);
                    }
                    Err(error) => bench.notify(
                        toast::error(t!(
                            "{name} couldn't be applied: {error}",
                            name = name,
                            error = error
                        ))
                        .autohide(false),
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

pub fn view(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let installing = bench.overlays.installing_theme.as_ref()?;
    let offered = &installing.theme;
    let t = Tokens::get(cx).clone();
    let term = &offered.terminal;
    let swatches = [
        &offered.chrome.acc,
        &term.red,
        &term.green,
        &term.yellow,
        &term.blue,
        &term.magenta,
        &term.cyan,
    ];
    let tone = if offered.dark {
        t!("Dark")
    } else {
        t!("Light")
    };
    let preview = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(SPACE_3)
        .px(SPACE_3)
        .py(SPACE_2)
        .rounded(radius_2())
        .border(theme::border())
        .border_color(theme::color(&offered.chrome.line))
        .bg(theme::color(&offered.chrome.bg))
        .child(
            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(theme::ui_text(TEXT_SM))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::color(&offered.chrome.ink))
                        .child(offered.name.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .px(SPACE_1)
                        .rounded(px(4.))
                        .border(theme::border())
                        .border_color(theme::color(&offered.chrome.line))
                        .text_size(theme::ui_text(TEXT_2XS))
                        .text_color(theme::color(&offered.chrome.ink_dim))
                        .child(tone),
                ),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(4.))
                .children(
                    swatches
                        .into_iter()
                        .map(|colour| div().size(px(8.)).rounded_full().bg(theme::color(colour))),
                ),
        );

    let fonts: Vec<&str> = [
        offered.style.ui_font.as_str(),
        offered.style.mono_font.as_str(),
    ]
    .into_iter()
    .filter(|family| !family.is_empty())
    .collect();
    let fonts_note = (!fonts.is_empty()).then(|| {
        div()
            .text_size(theme::ui_text(TEXT_XS))
            .text_color(t.text_tertiary)
            .child(t!("Fonts: {fonts}", fonts = fonts.join(", ")))
    });

    let body = dialog::marked_body()
        .gap(SPACE_3)
        .child(preview)
        .child(dialog::prose(
            t!(
                "Saves this theme to your imported themes and switches Sikemux to it. You can switch back or delete it any time in Settings → Appearance."
            ),
            &t,
        ))
        .children(fonts_note)
        .into_any_element();

    let this = cx.entity();
    let close: dialog::Answer = {
        let this = this.clone();
        Rc::new(move |_, cx| this.update(cx, |bench, cx| bench.close_theme_install(cx)))
    };
    let apply: dialog::Answer = {
        let this = this.clone();
        Rc::new(move |_, cx| this.update(cx, |bench, cx| bench.apply_offered_theme(cx)))
    };
    let label = if installing.working {
        t!("Applying…")
    } else {
        t!("Apply theme")
    };
    let foot = dialog::hinted_foot(dialog::escape(t!("cancel"), cx), cx)
        .child(dialog::button(
            "install-theme-cancel",
            t!("Cancel").into(),
            None,
            close.clone(),
            cx,
        ))
        .child(
            dialog::button(
                "install-theme-yes",
                label.into(),
                Some(t.accent),
                apply.clone(),
                cx,
            )
            .busy(installing.working),
        );
    let title = t!("Apply {name}?", name = offered.name);
    Some(
        dialog::marked_sheet(Icon::Contrast, title.into(), body, foot, apply, close, cx)
            .into_any_element(),
    )
}
