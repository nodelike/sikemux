//! Audio-reactive Cymatics (Chladni nodal) orb and compact waveform bars for unified voice UX.
//!
//! Draws GPU-batched soft particles on a polar lattice modulated by Chladni standing-wave modes
//! `(n, m)` per call phase. Runs zero background work on its own; callers pass a monotonically
//! advancing `phase_t` only while a call or recording is active.

use std::f32::consts::{PI, TAU};

use gpui_kit::{
    canvas, div, fill, point, px, size, AnyElement, App, Bounds, Hsla, IntoElement, ParentElement,
    Pixels, Styled,
};
use sikemux_view::voice::VoiceCallPhase;

use crate::theme::Tokens;

/// Formats elapsed milliseconds as `M:SS` (e.g. `0:14`, `2:05`).
pub fn format_elapsed_ms(elapsed_ms: u64) -> String {
    let total_secs = elapsed_ms / 1_000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins}:{secs:02}")
}

/// Compact vertical audio waveform glyph used in the composer Live Call button, minimized call
/// bar, dictation panel, and agent rail `Live` badge.
pub fn waveform_bars(
    heights: &[f32],
    bar_width: f32,
    gap: f32,
    color: Hsla,
    active_phase: Option<f32>,
) -> AnyElement {
    let mut row = div().flex().items_center().gap(px(gap));
    for (idx, base) in heights.iter().enumerate() {
        let h = match active_phase {
            Some(t) => {
                let wave = ((t * 2.4 + idx as f32 * 1.15).sin() * 0.5 + 0.5).clamp(0.18, 1.0);
                (base * (0.45 + 0.65 * wave)).max(3.)
            }
            None => *base,
        };
        row = row.child(div().w(px(bar_width)).h(px(h)).rounded_full().bg(color));
    }
    row.into_any_element()
}

/// Chladni nodal particle field orb matching the approved Aura Noir unified voice UX.
pub fn cymatics_orb(phase: VoiceCallPhase, time_secs: f32, diameter: f32, cx: &App) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let (primary, secondary, modes, energy, spin) = match phase {
        VoiceCallPhase::Listening => (t.accent, t.live, (2.0_f32, 3.0_f32), 0.72_f32, 0.42_f32),
        VoiceCallPhase::Thinking => (t.warn, t.accent, (3.0_f32, 4.0_f32), 0.80_f32, 0.75_f32),
        VoiceCallPhase::Speaking => (t.accent, t.live, (3.0_f32, 5.0_f32), 1.00_f32, 0.62_f32),
        VoiceCallPhase::BargeIn => (t.live, t.accent, (2.0_f32, 5.0_f32), 0.95_f32, 0.95_f32),
        VoiceCallPhase::Muted => (
            t.text_tertiary,
            t.text_disabled,
            (2.0_f32, 2.0_f32),
            0.22_f32,
            0.0_f32,
        ),
    };

    let rings = if diameter >= 100. { 9usize } else { 5usize };
    let border_ring = Hsla {
        a: if phase == VoiceCallPhase::Muted {
            0.14
        } else {
            0.24
        },
        ..primary
    };
    let core_glow = Hsla {
        a: if phase == VoiceCallPhase::Muted {
            0.05
        } else {
            0.12
        },
        ..primary
    };
    let inner_glow = Hsla {
        a: if phase == VoiceCallPhase::Muted {
            0.04
        } else {
            0.14
        },
        ..secondary
    };

    canvas(
        |_, _, _| (),
        move |bounds: Bounds<Pixels>, (), window, _| {
            let cx_px = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
            let cy_px = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
            let max_r =
                (f32::from(bounds.size.width).min(f32::from(bounds.size.height)) * 0.46).max(8.);

            // Soft ambient halo behind nodal field.
            let halo_r = max_r * (1.02 + 0.04 * energy * (time_secs * 1.9).sin());
            let halo_bounds = Bounds {
                origin: point(px(cx_px - halo_r), px(cy_px - halo_r)),
                size: size(px(halo_r * 2.), px(halo_r * 2.)),
            };
            window.paint_quad(fill(halo_bounds, core_glow).corner_radii(px(halo_r)));

            let inner_r = max_r * (0.56 + 0.05 * energy * (time_secs * 2.5 + 1.1).cos());
            let inner_bounds = Bounds {
                origin: point(px(cx_px - inner_r), px(cy_px - inner_r)),
                size: size(px(inner_r * 2.), px(inner_r * 2.)),
            };
            window.paint_quad(fill(inner_bounds, inner_glow).corner_radii(px(inner_r)));

            // Thin circular horizon ring.
            let ring_dots = if diameter >= 100. { 48usize } else { 24usize };
            let ring_dot_size = if diameter >= 100. { 1.4 } else { 1.1 };
            for i in 0..ring_dots {
                let theta = (i as f32 / ring_dots as f32) * TAU + time_secs * spin * 0.25;
                let rx = cx_px + theta.cos() * max_r;
                let ry = cy_px + theta.sin() * max_r;
                let dot = Bounds {
                    origin: point(px(rx - ring_dot_size * 0.5), px(ry - ring_dot_size * 0.5)),
                    size: size(px(ring_dot_size), px(ring_dot_size)),
                };
                window.paint_quad(fill(dot, border_ring).corner_radii(px(ring_dot_size * 0.5)));
            }

            // Chladni nodal particles across concentric polar rings.
            let (n_mode, m_mode) = modes;
            let drift = time_secs * spin;
            let breathe = 1.0 + 0.06 * energy * (time_secs * 2.7).sin();

            for ring in 1..=rings {
                let frac = ring as f32 / (rings as f32 + 0.35);
                let count = (ring * 7).max(6);
                for k in 0..count {
                    let base_theta =
                        (k as f32 / count as f32) * TAU + (ring as f32) * 0.41 + drift * 0.35;
                    let u = frac * base_theta.cos() * PI;
                    let v = frac * base_theta.sin() * PI;
                    let chladni = (n_mode * u + drift).cos() * (m_mode * v - drift * 0.6).cos()
                        - (m_mode * u - drift * 0.5).cos() * (n_mode * v + drift).cos();
                    // Particles brighten along Chladni nodal lines (where |chladni| is near 0).
                    let nodal = (1.0 - (chladni.abs() * 0.82).min(1.0)).powf(1.8);
                    if nodal < 0.14 {
                        continue;
                    }
                    let radial_nudge = 1.0 + 0.08 * energy * chladni * (time_secs * 3.1).sin();
                    let r = max_r * frac * breathe * radial_nudge;
                    let x = cx_px + base_theta.cos() * r;
                    let y = cy_px + base_theta.sin() * r;
                    let mix = (frac * 0.65 + (base_theta.sin() * 0.5 + 0.5) * 0.35).clamp(0., 1.);
                    let base_color = if mix > 0.58 { secondary } else { primary };
                    let alpha = (0.16 + 0.78 * nodal * (0.45 + 0.55 * energy)).clamp(0.08, 0.96);
                    let dot_r = if diameter >= 100. {
                        1.15 + nodal * 1.95
                    } else {
                        0.9 + nodal * 1.1
                    };
                    let dot_bounds = Bounds {
                        origin: point(px(x - dot_r), px(y - dot_r)),
                        size: size(px(dot_r * 2.), px(dot_r * 2.)),
                    };
                    let color = Hsla {
                        a: alpha,
                        ..base_color
                    };
                    window.paint_quad(fill(dot_bounds, color).corner_radii(px(dot_r)));
                }
            }
        },
    )
    .size(px(diameter))
    .into_any_element()
}
