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

pub fn linux_parked_placement(css_size: (f64, f64), gtk_scale: f64) -> LinuxParkedPlacement {
    let scale = gtk_scale.max(1.0);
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
    let gtk_scale = gtk_scale.max(1.0);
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
mod tests {
    use super::*;

    fn area(width: f64, height: f64) -> BrowserBounds {
        BrowserBounds {
            x: 100.0,
            y: 50.0,
            width,
            height,
            clip_left: 0.0,
            clip_right: 0.0,
            holes: Vec::new(),
            dim: 0.0,
            opacity: 1.0,
            bottom_radius: 0.0,
            scale: 1.0,
        }
    }

    const SEEN: (f64, f64) = (900.0, 700.0);

    #[test]
    fn a_wide_viewport_lays_out_at_its_size_and_is_drawn_at_half_in_a_narrow_pane() {
        let desktop = Viewport::preset("desktop").unwrap();
        let Layout::Shown { frame, page } = layout(Some(&area(640.0, 900.0)), Some(desktop), SEEN)
        else {
            panic!("the shown tab was parked");
        };
        assert_eq!(page, Some((1440.0, 900.0)));
        assert_eq!((frame.width, frame.height), (640.0, 400.0));
        assert_eq!((frame.x, frame.y), (100.0, 50.0));
    }

    #[test]
    fn a_small_viewport_keeps_its_size_and_sits_centred_along_the_top() {
        let mobile = Viewport::preset("mobile").unwrap();
        let frame = fit(&area(1200.0, 900.0), mobile);
        assert_eq!((frame.width, frame.height), (390.0, 844.0));
        assert_eq!(frame.x, 100.0 + (1200.0 - 390.0) / 2.0);
        assert_eq!(frame.y, 50.0);
    }

    #[test]
    fn a_tall_viewport_is_fitted_by_its_height() {
        let tablet = Viewport::preset("tablet").unwrap();
        let frame = fit(&area(1200.0, 590.0), tablet);
        assert_eq!((frame.width, frame.height), (410.0, 590.0));
    }

    #[test]
    fn clips_and_holes_move_into_the_page_s_own_pixels() {
        let mut pane = area(1000.0, 1000.0);
        pane.clip_left = 400.0;
        pane.holes.push(BrowserHole {
            x: 500.0,
            y: 20.0,
            width: 40.0,
            height: 40.0,
            radius: 6.0,
        });
        let frame = fit(&pane, Viewport::sized(400, 400).unwrap());
        assert_eq!(frame.x, 400.0);
        assert_eq!(frame.clip_left, 100.0);
        assert_eq!(frame.clip_right, 0.0);
        assert_eq!((frame.holes[0].x, frame.holes[0].y), (200.0, 20.0));

        let halved = fit(&pane, Viewport::sized(2000, 2000).unwrap());
        assert_eq!(halved.width, 1000.0);
        assert_eq!(halved.clip_left, 800.0);
        assert_eq!(
            (
                halved.holes[0].x,
                halved.holes[0].width,
                halved.holes[0].radius
            ),
            (1000.0, 80.0, 12.0)
        );
    }

    #[test]
    fn a_tab_that_follows_the_pane_takes_the_pane_as_it_is() {
        let pane = area(640.0, 480.0);
        let shown = layout(Some(&pane), None, SEEN);
        assert_eq!(
            shown,
            Layout::Shown {
                frame: pane,
                page: None
            }
        );
        assert_eq!(shown.page_size(), (640.0, 480.0));
    }

    #[test]
    fn a_parked_tab_lays_out_at_its_viewport_or_the_pane_s_last_real_size() {
        let mobile = Viewport::preset("mobile").unwrap();
        assert_eq!(
            layout(None, Some(mobile), SEEN),
            Layout::Parked {
                page: (390.0, 844.0)
            }
        );
        assert_eq!(layout(None, None, SEEN), Layout::Parked { page: SEEN });
    }

    #[test]
    fn a_pane_shrunk_to_a_sliver_counts_as_collapsed() {
        assert!(collapsed(&area(1.0, 1.0)));
        assert!(collapsed(&area(900.0, 12.0)));
        assert!(!collapsed(&area(320.0, 240.0)));
    }

    #[test]
    fn the_page_s_reported_size_is_read_and_matched_to_the_pixel() {
        assert_eq!(parse_inner_size(r#""1280x800""#), Some((1280.0, 800.0)));
        assert_eq!(parse_inner_size("1280x800"), None);
        assert_eq!(parse_inner_size(r#""nonsense""#), None);
        assert!(matches((640.0, 480.0), (640.4, 479.6)));
        assert!(!matches((1280.0, 1280.0), (1280.0, 800.0)));
    }

    #[test]
    fn sizes_outside_the_range_are_refused() {
        assert!(Viewport::sized(100, 800).is_err());
        assert!(Viewport::sized(1280, 5000).is_err());
        assert!(Viewport::preset("watch").is_none());
    }

    #[test]
    fn linux_parked_page_preview_keeps_css_logical_pixels_on_hidpi() {
        let desktop = linux_parked_placement((1120.0, 760.0), 2.0);
        assert_eq!(desktop.logical_view_size, (1120.0, 760.0));
        assert_eq!(desktop.clip_size, (2240.0, 1520.0));
        assert_eq!(desktop.zoom, 1.0);

        let mobile = linux_parked_placement((390.0, 760.0), 2.0);
        assert_eq!(mobile.logical_view_size, (390.0, 760.0));
        assert_eq!(mobile.clip_size, (780.0, 1520.0));
        assert_eq!(mobile.zoom, 1.0);

        let standard = linux_parked_placement((1120.0, 760.0), 1.0);
        assert_eq!(standard.logical_view_size, (1120.0, 760.0));
        assert_eq!(standard.clip_size, (1120.0, 760.0));
    }

    #[test]
    fn linux_shown_placement_scales_x11_device_pixels_and_keeps_fixed_viewport_css_width() {
        let hidpi =
            linux_shown_placement((100.0, 50.0, 640.0, 480.0), (10.0, 20.0), 2.0, 2.0, None);
        assert_eq!(hidpi.page, (200.0, 100.0, 1280.0, 960.0));
        assert_eq!(hidpi.shown, (220.0, 100.0, 1220.0, 960.0));
        assert_eq!(hidpi.zoom, 1.0);

        let fixed_2x = linux_shown_placement(
            (100.0, 50.0, 277.5, 600.0),
            (0.0, 0.0),
            2.0,
            2.0,
            Some(390.0),
        );
        let gtk_logical_width = fixed_2x.page.2 / 2.0;
        let effective_css_width = gtk_logical_width / fixed_2x.zoom;
        assert!((effective_css_width - 390.0).abs() < 1e-6);

        let fractional = linux_shown_placement(
            (100.0, 50.0, 390.0, 600.0),
            (0.0, 0.0),
            1.5,
            1.0,
            Some(390.0),
        );
        assert_eq!(fractional.page, (150.0, 75.0, 585.0, 900.0));
        let effective_css_width = (fractional.page.2 / 1.0) / fractional.zoom;
        assert!((effective_css_width - 390.0).abs() < 1e-6);
    }
}
