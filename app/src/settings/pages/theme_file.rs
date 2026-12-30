//! Themes as files: one brought in from a Sikemux or Ghostty theme file or worked out from a
//! picture, one written out to edit elsewhere, and one of the person's own taken away.

use std::path::PathBuf;

use gpui_kit::{Context, PathPromptOptions, Window};
use sikemux_calls::call;
use sikemux_calls::themes::{ThemeIdParams, ThemePaletteParams, ThemeParams};
use sikemux_calls::wallpaper::PixelsParams;
use sikemux_view::theme::{Theme, ThemeSource};

use crate::core::Target;
use crate::theme_install;
use crate::workbench::Workbench;

/// `#rrggbb` for a colour the picker chose.
pub(super) fn hex(color: gpui_kit::Hsla) -> String {
    let rgba = color.to_rgb();
    let byte = |part: f32| (part.clamp(0., 1.) * 255.).round() as u8;
    format!(
        "#{:02x}{:02x}{:02x}",
        byte(rgba.r),
        byte(rgba.g),
        byte(rgba.b)
    )
}

/// Asks for one file, and hands its path to `then`.
pub(super) fn pick_file(
    window: &mut Window,
    cx: &mut Context<Workbench>,
    then: impl FnOnce(&mut Workbench, PathBuf, &mut Window, &mut Context<Workbench>) + 'static,
) {
    let picked = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: None,
    });
    cx.spawn_in(window, async move |bench, cx| {
        let Ok(Ok(Some(paths))) = picked.await else {
            return;
        };
        let Some(path) = paths.into_iter().next() else {
            return;
        };
        let _ = bench.update_in(cx, |bench, window, cx| then(bench, path, window, cx));
    })
    .detach();
}

#[derive(Clone)]
pub enum Picture {
    PaneImage,
    File(PathBuf),
}

const PICTURES: [&str; 9] = [
    "png", "jpg", "jpeg", "gif", "webp", "heic", "bmp", "tif", "tiff",
];

/// Keeps `theme` among the person's themes under a new id and wears it, saying so.
fn keep(bench: &Workbench, mut theme: Theme, cx: &mut Context<Workbench>) {
    theme.id = theme_install::new_id();
    let name = theme.name.clone();
    let asked =
        Target::here(&bench.asks).request_typed::<call::SaveTheme>(ThemePaletteParams { theme });
    cx.spawn(async move |bench, cx| {
        let note = match asked.await {
            Ok(()) => crate::toast::success(t!("Now wearing {name}", name = name)),
            Err(error) => crate::toast::error(error.to_string()),
        };
        let _ = bench.update(cx, |bench, cx| bench.notify(note, cx));
    })
    .detach();
}

/// Brings in a Sikemux theme, a Ghostty theme or a picture to work a theme out of, and wears it.
pub fn import(
    bench: &mut Workbench,
    path: PathBuf,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let picture = path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| PICTURES.contains(&extension.to_lowercase().as_str()));
    if picture {
        return from_picture(bench, Picture::File(path), window, cx);
    }
    cx.spawn_in(window, async move |bench, cx| {
        let read = cx
            .background_executor()
            .spawn(async move {
                let text = std::fs::read_to_string(&path).ok()?;
                let stem = path.file_stem()?.to_string_lossy().into_owned();
                serde_json::from_str::<serde_json::Value>(&text)
                    .and_then(serde_json::from_value::<Theme>)
                    .ok()
                    .or_else(|| sikemux_corekit::themes::from_ghostty_file(&stem, &text))
            })
            .await;
        let _ = bench.update(cx, |bench, cx| match read {
            Some(theme) => keep(bench, theme, cx),
            None => bench.notify(
                crate::toast::error(t!("This file isn't a Sikemux or Ghostty theme.")),
                cx,
            ),
        });
    })
    .detach();
}

/// Writes the worn theme out as a file the person picks.
pub fn export(bench: &Workbench, cx: &mut Context<Workbench>) {
    let id = bench.preferences().theme_id.clone();
    let asked =
        Target::here(&bench.asks).request_typed::<call::Theme>(Some(ThemeParams { id: Some(id) }));
    cx.spawn(async move |bench, cx| {
        let Ok(palette) = asked.await else {
            return;
        };
        let Ok(text) = serde_json::to_value(&palette.theme)
            .and_then(|value| sikemux_base::json::to_string_pretty(&value))
        else {
            return;
        };
        let name = format!("{}.json", palette.theme.name);
        let folder = sikemux_process::paths::home()
            .map(|home| home.join("Downloads"))
            .unwrap_or_default();
        let picked = cx.update(|cx| cx.prompt_for_new_path(&folder, Some(&name)));
        let Ok(Ok(Some(path))) = picked.await else {
            return;
        };
        let note = match std::fs::write(&path, text) {
            Ok(()) => crate::toast::success(t!(
                "Saved the theme as {name}",
                name = path.file_name().unwrap_or_default().to_string_lossy()
            )),
            Err(error) => {
                crate::toast::error(t!("The theme could not be saved: {error}", error = error))
            }
        };
        let _ = bench.update(cx, |bench, cx| bench.notify(note, cx));
    })
    .detach();
}

/// Opens the web Theme Editor preloaded with the theme currently worn.
pub fn open_editor(bench: &Workbench, cx: &mut Context<Workbench>) {
    let id = bench.preferences().theme_id.clone();
    let is_builtin = bench
        .reads
        .themes
        .iter()
        .any(|summary| summary.id == id && summary.source == ThemeSource::Sikemux);
    if is_builtin {
        cx.open_url(&theme_install::editor_preset_url(&id));
        return;
    }
    let asked =
        Target::here(&bench.asks).request_typed::<call::Theme>(Some(ThemeParams { id: Some(id) }));
    cx.spawn(async move |_, cx| {
        let url = match asked.await {
            Ok(palette) => theme_install::editor_theme_url(&palette.theme),
            Err(_) => theme_install::EDITOR_URL.to_owned(),
        };
        cx.update(|cx| cx.open_url(&url));
    })
    .detach();
}

/// Works out a theme from the colours of the pane image or a picture file, and wears it.
pub fn from_picture(
    bench: &mut Workbench,
    picture: Picture,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let path = match picture {
        Picture::PaneImage => bench.preferences().pane_image.clone().map(PathBuf::from),
        Picture::File(ref path) => Some(path.clone()),
    };
    let Some(path) = path else {
        return;
    };
    super::appearance::reading(bench, true, cx);
    let asks = bench.asks.clone();
    cx.spawn_in(window, async move |bench, cx| {
        let read = cx
            .background_executor()
            .spawn(async move { picture::pixels(&path) })
            .await;
        let unread = read.is_none();
        let theme = match read {
            Some((name, pixels)) => {
                let asked = Target::here(&asks)
                    .request_typed::<call::ThemeFromPixels>(PixelsParams { name, pixels });
                asked.await.ok()
            }
            None => None,
        };
        let _ = bench.update(cx, |bench, cx| {
            super::appearance::reading(bench, false, cx);
            if unread {
                let note = match picture {
                    Picture::PaneImage => t!("This pane image's format can't be read."),
                    Picture::File(_) => t!("This picture's format can't be read."),
                };
                bench.notify(crate::toast::error(note), cx);
            }
            if let Some(theme) = theme {
                keep(bench, theme, cx);
            }
        });
    })
    .detach();
}

/// Asks before taking away one of the person's own themes; the default one is worn again when
/// it was worn.
pub fn delete(bench: &mut Workbench, id: String, name: String, cx: &mut Context<Workbench>) {
    bench.confirm(
        t!("Delete {name}?", name = name),
        t!("The theme is deleted here. A copy you exported stays where you saved it."),
        t!("Delete"),
        true,
        move |bench, yes, _, cx| {
            if !yes {
                return;
            }
            let asked = Target::here(&bench.asks)
                .request_typed::<call::DeleteTheme>(ThemeIdParams { id: id.clone() });
            let name = name.clone();
            cx.spawn(async move |bench, cx| {
                let note = match asked.await {
                    Ok(()) => crate::toast::success(t!("Deleted {name}", name = name)),
                    Err(error) => crate::toast::error(error.to_string()),
                };
                let _ = bench.update(cx, |bench, cx| bench.notify(note, cx));
            })
            .detach();
        },
        cx,
    );
}

mod picture {
    use std::path::Path;

    use base64::Engine;

    /// How many pixels across a picture is shrunk to before its colours are read.
    const SIZE: u32 = 160;

    /// The picture's name and its pixels, shrunk, as base64 RGBA.
    pub fn pixels(path: &Path) -> Option<(String, String)> {
        let name = path.file_stem()?.to_string_lossy().into_owned();
        let image = shrunk(path)?;
        let pixels = base64::engine::general_purpose::STANDARD.encode(image.as_raw());
        Some((name, pixels))
    }

    /// Mac pictures are often HEIC, which only `sips` reads, so it turns them into a small
    /// PNG first.
    #[cfg(target_os = "macos")]
    fn shrunk(path: &Path) -> Option<image::RgbaImage> {
        let out = tempfile::Builder::new().suffix(".png").tempfile().ok()?;
        let shrunk = sikemux_process::user_environment::command("/usr/bin/sips")
            .args(["-s", "format", "png", "-Z", &SIZE.to_string()])
            .arg(path)
            .arg("--out")
            .arg(out.path())
            .stdout(sikemux_process::command::Stdio::null())
            .stderr(sikemux_process::command::Stdio::null())
            .status()
            .ok()?;
        if !shrunk.success() {
            return None;
        }
        let bytes = std::fs::read(out.path()).ok()?;
        Some(crate::picture::decode_bytes(&bytes, None).ok()?.to_rgba8())
    }

    #[cfg(not(target_os = "macos"))]
    fn shrunk(path: &Path) -> Option<image::RgbaImage> {
        let bytes = std::fs::read(path).ok()?;
        Some(
            crate::picture::decode_bytes(&bytes, None)
                .ok()?
                .thumbnail(SIZE, SIZE)
                .to_rgba8(),
        )
    }
}
