use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Default)]
pub struct ThemeParams {
    pub id: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct ThemePaletteParams {
    pub theme: sikemux_view::theme::Theme,
}

#[derive(Serialize, Deserialize)]
pub struct ThemeIdParams {
    pub id: String,
}
