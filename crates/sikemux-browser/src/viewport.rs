//! A tab can be held at a fixed viewport, whatever size the pane is. The page
//! lays out at exactly that size, and its view is drawn scaled down to fit the
//! pane, never up, centred along the top of it with the pane showing around it.

use serde::Serialize;

use crate::{mobile_user_agent, BrowserBounds, BrowserHole};

const MIN_SIZE: u32 = 200;
const MAX_SIZE: u32 = 4000;
/// A pane this narrow or short is collapsed or still being laid out, not showing a page.
const MIN_SHOWN: f64 = 40.0;

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Viewport {
    pub width: u32,
    pub height: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preset: Option<&'static str>,
}

impl Viewport {
    pub fn sized(width: u32, height: u32) -> Result<Self, String> {
        let allowed = MIN_SIZE..=MAX_SIZE;
        if !allowed.contains(&width) || !allowed.contains(&height) {
            return Err(format!(
                "width and height must each be between {MIN_SIZE} and {MAX_SIZE}"
            ));
        }
        Ok(Self {
            width,
            height,
            preset: None,
        })
    }

    pub fn preset(name: &str) -> Option<Self> {
        let (preset, width, height) = match name {
            "desktop" => ("desktop", 1440, 900),
            "tablet" => ("tablet", 820, 1180),
            "mobile" => ("mobile", 390, 844),
            _ => return None,
        };
        Some(Self {
            width,
            height,
            preset: Some(preset),
        })
    }

    /// Sites pick their phone layout by the agent string, so the mobile preset
    /// introduces itself as an iPhone. An iPad's Safari already claims to be a Mac.
    pub fn user_agent(&self) -> Option<&'static str> {
        (self.preset == Some("mobile")).then(mobile_user_agent)
    }

    fn size(&self) -> (f64, f64) {
        (f64::from(self.width), f64::from(self.height))
    }
}

/// Where a tab's view goes and the size its page lays out at, in CSS pixels.
#[derive(Clone, Debug, PartialEq)]
pub enum Layout {
    /// In the pane at `frame`, in the window's coordinates. With `page`, the
    /// page lays out at that size and is drawn scaled into `frame`. The clips
    /// and holes are always in the page's own pixels.
    Shown {
        frame: BrowserBounds,
        page: Option<(f64, f64)>,
    },
    /// Out of sight, still laid out at `page` so the agent reads a real layout.
    Parked { page: (f64, f64) },
}

impl Layout {
    pub fn page_size(&self) -> (f64, f64) {
        match self {
            Layout::Shown {
                page: Some(page), ..
            }
            | Layout::Parked { page } => *page,
            Layout::Shown { frame, page: None } => (frame.width, frame.height),
        }
    }
}

/// `area` is the pane's page area when this tab is the one it shows, and
/// `last_seen` the size that area last had, which a parked tab keeps.
pub fn layout(
    area: Option<&BrowserBounds>,
    fixed: Option<Viewport>,
    last_seen: (f64, f64),
) -> Layout {
    match (area, fixed) {
        (Some(area), Some(fixed)) => Layout::Shown {
            frame: fit(area, fixed),
            page: Some(fixed.size()),
        },
        (Some(area), None) => Layout::Shown {
            frame: area.clone(),
            page: None,
        },
        (None, Some(fixed)) => Layout::Parked { page: fixed.size() },
        (None, None) => Layout::Parked { page: last_seen },
    }
}

/// A pane that has shrunk to nothing, as it does while hidden or collapsed.
pub fn collapsed(area: &BrowserBounds) -> bool {
    area.width < MIN_SHOWN || area.height < MIN_SHOWN
}

/// Where the scaled page goes inside the pane's page area.
fn fit(area: &BrowserBounds, viewport: Viewport) -> BrowserBounds {
    let (width, height) = viewport.size();
    let scale = (area.width / width).min(area.height / height).min(1.0);
    let (placed_width, placed_height) = (width * scale, height * scale);
    let x = area.x + (area.width - placed_width) / 2.0;
    let y = area.y;
    let seen_from = area.x + area.clip_left;
    let seen_to = area.x + area.width - area.clip_right;
    let clip_left = (seen_from - x).clamp(0.0, placed_width);
    let clip_right = (x + placed_width - seen_to).clamp(0.0, placed_width - clip_left);
    BrowserBounds {
        x,
        y,
        width: placed_width,
        height: placed_height,
        clip_left: clip_left / scale,
        clip_right: clip_right / scale,
        holes: area
            .holes
            .iter()
            .map(|hole| BrowserHole {
                x: (hole.x - (x - area.x)) / scale,
                y: (hole.y - (y - area.y)) / scale,
                width: hole.width / scale,
                height: hole.height / scale,
                radius: hole.radius / scale,
            })
            .collect(),
        dim: area.dim,
        opacity: area.opacity,
        bottom_radius: area.bottom_radius / scale,
        scale: area.scale,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinuxParkedPlacement {
    pub clip_size: (f64, f64),
    pub logical_view_size: (f64, f64),
    pub zoom: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinuxShownPlacement {
    pub shown: (f64, f64, f64, f64),
    pub page: (f64, f64, f64, f64),
    pub zoom: f64,
}

fn sanitize_gtk_scale(gtk_scale: f64) -> f64 {
    if gtk_scale.is_finite() && gtk_scale >= 1.0 {
        gtk_scale
    } else {
        1.0
    }
}

pub fn linux_initial_child_size(size: (f64, f64)) -> (u32, u32) {
    let clamp = |value: f64| -> u32 {
        if value.is_finite() {
            value.round().clamp(1.0, f64::from(u16::MAX)) as u32
        } else {
            1
        }
    };
    (clamp(size.0), clamp(size.1))
}

pub fn linux_logical_bounds(
    origin: (f64, f64),
    size: (f64, f64),
    gtk_scale: f64,
) -> ((f64, f64), (f64, f64)) {
    let scale = sanitize_gtk_scale(gtk_scale);
    let coord = |value: f64| {
        if value.is_finite() {
            value / scale
        } else {
            0.0
        }
    };
    let dim = |value: f64| {
        if value.is_finite() {
            value.max(0.0) / scale
        } else {
            0.0
        }
    };
    (
        (coord(origin.0), coord(origin.1)),
        (dim(size.0), dim(size.1)),
    )
}

pub fn linux_parked_placement(css_size: (f64, f64), gtk_scale: f64) -> LinuxParkedPlacement {
    let scale = sanitize_gtk_scale(gtk_scale);
    LinuxParkedPlacement {
        clip_size: (css_size.0 * scale, css_size.1 * scale),
        logical_view_size: css_size,
        zoom: 1.0,
    }
}

pub fn linux_shown_placement(
    frame: (f64, f64, f64, f64),
    sides: (f64, f64),
    window_scale: f64,
    gtk_scale: f64,
    page_width: Option<f64>,
) -> LinuxShownPlacement {
    let scale = if window_scale.is_finite() && window_scale > 0.0 {
        window_scale
    } else {
        1.0
    };
    let gtk_scale = sanitize_gtk_scale(gtk_scale);
    let page = (
        frame.0 * scale,
        frame.1 * scale,
        frame.2 * scale,
        frame.3 * scale,
    );
    let left = sides.0 * scale;
    let right = sides.1 * scale;
    let shown = (
        page.0 + left,
        page.1,
        (page.2 - left - right).max(0.0),
        page.3,
    );
    let zoom = page_width.map_or(1.0, |width| (page.2 / gtk_scale) / width);
    LinuxShownPlacement { shown, page, zoom }
}

/// Whether the page's own `innerWidth` and `innerHeight` match `expected`.
/// They are whole numbers, so a fractional pane rounds either way.
pub fn matches(reported: (f64, f64), expected: (f64, f64)) -> bool {
    (reported.0 - expected.0).abs() < 1.0 && (reported.1 - expected.1).abs() < 1.0
}

pub fn parse_inner_size(raw: &str) -> Option<(f64, f64)> {
    let text = match serde_json::from_str::<serde_json::Value>(raw).ok()? {
        serde_json::Value::String(text) => text,
        _ => return None,
    };
    let (width, height) = text.split_once('x')?;
    Some((width.parse().ok()?, height.parse().ok()?))
}
#[cfg(test)]
#[path = "viewport_tests.rs"]
mod tests;
