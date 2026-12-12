use serde::{Deserialize, Serialize};

use crate::prefs::PaneCoverage;
use crate::theme::theme_parts;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BackdropKind {
    #[default]
    Grain,
    Gradient,
    Stars,
    Grid,
}

impl BackdropKind {
    pub fn solid(self) -> f64 {
        match self {
            Self::Grain => 0.85,
            Self::Gradient => 0.35,
            Self::Stars => 0.9,
            Self::Grid => 0.6,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GridShape {
    Lines,
    #[default]
    Dots,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Moments {
    #[default]
    Off,
    Quiet,
    Full,
}

theme_parts! {
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct ThemeBackdrop / ThemeBackdropChanges {
    pub kind: BackdropKind,
    pub strength: f64,
    pub speed: f64,
    pub scale: f64,
    pub inks: Vec<String>,
    pub coverage: PaneCoverage,
    pub seed: u32,
    pub softness: f64,
    pub dither: f64,
    pub density: f64,
    pub twinkle: f64,
    pub depth: u8,
    pub drift: f64,
    pub shape: GridShape,
    pub cell: f64,
    pub weight: f64,
    pub mood: bool,
    pub moments: Moments,
}
}

impl Eq for ThemeBackdrop {}

impl Default for ThemeBackdrop {
    fn default() -> Self {
        Self {
            kind: BackdropKind::Grain,
            strength: 1.,
            speed: 1.,
            scale: 1.,
            inks: Vec::new(),
            coverage: PaneCoverage::Band,
            seed: 0,
            softness: 0.6,
            dither: 0.,
            density: 0.5,
            twinkle: 0.5,
            depth: 2,
            drift: 0.2,
            shape: GridShape::Dots,
            cell: 24.,
            weight: 1.,
            mood: false,
            moments: Moments::Off,
        }
    }
}

impl ThemeBackdrop {
    pub fn is_plain(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WornBackdrop {
    pub look: ThemeBackdrop,
    pub inks: Vec<String>,
    pub most: f64,
    pub warn: String,
    pub glow: f64,
    pub sparks: Vec<String>,
    pub spark: f64,
}

impl Eq for WornBackdrop {}

impl Default for WornBackdrop {
    fn default() -> Self {
        Self {
            look: ThemeBackdrop::default(),
            inks: Vec::new(),
            most: 2.,
            warn: String::new(),
            glow: 0.,
            sparks: Vec::new(),
            spark: 0.,
        }
    }
}
