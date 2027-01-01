//! The theme palette: every theme, each worn by the window while it is
//! highlighted, and the person's own put back when they leave without one.

use crate::core::Target;
use gpui_kit::{Context, SharedString, Window};
use sikemux_calls::call;
use sikemux_calls::params::NoParams;
use sikemux_calls::themes::ThemeParams;
use sikemux_view::prefs::PreferenceChange;
use sikemux_view::theme::{ThemeSource, ThemeSummary};

use crate::palette::{Row, Spec};
use crate::theme;
use crate::workbench::Workbench;

const ID: &str = "theme.switch";

fn rows(themes: Vec<ThemeSummary>) -> Vec<Row> {
    let mut themes = themes;
    sikemux_base::sort::by_key(&mut themes, |summary| match summary.source {
        ThemeSource::Custom => 0,
        ThemeSource::Omarchy => 1,
        ThemeSource::Sikemux => 2,
        ThemeSource::Ghostty => 3,
    });
    themes
        .into_iter()
        .map(|summary| {
            let group = match summary.source {
                ThemeSource::Custom => t!("Yours"),
                ThemeSource::Omarchy => "Omarchy",
                ThemeSource::Sikemux => "Sikemux",
                ThemeSource::Ghostty => "Ghostty",
            };
            Row::new(summary.id, summary.name)
                .meta(if summary.dark {
                    t!("dark")
                } else {
                    t!("light")
                })
                .group(group)
        })
        .collect()
}

impl Workbench {
    pub fn toggle_theme_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current: SharedString = self.preferences().theme_id.clone().into();
        let spec = Spec::new(ID, t!("pick a theme…"), Vec::new(), |row, bench, _, _| {
            crate::settings::set(bench, PreferenceChange::ThemeId(row.key.to_string()));
        })
        .start(current)
        .empty(t!("reading themes…"))
        .width(440.)
        .browse(|row, bench, _, cx| bench.wear_theme(Some(row.key.clone()), cx))
        .cancel(|bench, _, cx| bench.wear_theme(None, cx));
        self.toggle_palette(spec, window, cx);
        let listed = Target::here(&self.asks).request_typed::<call::Themes>(NoParams {});
        cx.spawn(async move |this, cx| {
            let Ok(themes) = listed.await else {
                return;
            };
            let _ = this.update(cx, |bench, cx| {
                if let Some(palette) = bench
                    .overlays
                    .palette
                    .as_mut()
                    .filter(|palette| palette.id() == ID)
                {
                    palette.refill(rows(themes), cx);
                    bench.parts.redraw(&bench.parts.finder, cx);
                }
            });
        })
        .detach();
    }

    /// Draws the window in theme `id`, or in the person's own theme again.
    fn wear_theme(&self, id: Option<SharedString>, cx: &mut Context<Self>) {
        let worn = Target::here(&self.asks).request_typed::<call::Theme>(Some(ThemeParams {
            id: id.as_ref().map(ToString::to_string),
        }));
        cx.spawn(async move |this, cx| {
            let Ok(palette) = worn.await else {
                return;
            };
            let _ = this.update(cx, |bench, cx| {
                let highlighted = bench
                    .overlays
                    .palette
                    .as_ref()
                    .filter(|open| open.id() == ID)
                    .and_then(|open| open.highlighted());
                if highlighted == id {
                    theme::apply(&palette, cx);
                    crate::syntax::restyle(cx);
                    cx.refresh_windows();
                }
            });
        })
        .detach();
    }
}
