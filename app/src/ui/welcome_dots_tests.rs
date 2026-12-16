use super::*;
use gpui::InteractiveElement;
use std::cell::Cell;
use std::rc::Rc;

fn test_palette() -> Palette {
    Palette {
        tint: [0.635, 0.467, 1.0],
        deep: [0.23, 0.17, 0.52],
        alt: [0.4, 0.85, 0.72],
        bright: [0.95, 0.92, 1.0],
        dark: true,
    }
}

fn test_props() -> Props {
    Props {
        palette: test_palette(),
        glow: 1.0,
        show_field: true,
        reduce_motion: false,
        corner_radius: 10.0,
    }
}

#[test]
fn fast_sin_matches_std_within_tolerance() {
    for i in -1000..=1000 {
        let x = i as f32 * 0.037;
        let diff = (fast_sin(x) - x.sin()).abs();
        assert!(diff < 0.0015, "fast_sin({x}) diverged by {diff}");
    }
}

#[test]
fn stateless_gpu_roll_matches_field_specs_exact() {
    let specs = &field_specs().draw;
    let roll_gpu = |state: u32| -> f32 {
        let mut v = (state ^ (state >> 15)).wrapping_mul(1 | state);
        v = v.wrapping_add((v ^ (v >> 7)).wrapping_mul(61 | v)) ^ v;
        (v ^ (v >> 14)) as f32 * (1.0 / 4_294_967_296.0)
    };
    for (idx, spec) in specs.iter().enumerate() {
        let i = idx as u32;
        let s1 = 3u32.wrapping_add((2 * i + 1).wrapping_mul(0x6d2b79f5));
        let s2 = s1.wrapping_add(0x6d2b79f5);
        let cx = roll_gpu(s1);
        let cy = roll_gpu(s2);
        let hx = (0.5 + i as f32 * 0.754_877_7 + cx * 0.004).fract();
        let hy = (0.5 + i as f32 * 0.569_840_3 + cy * 0.004).fract();
        assert!((cx - spec.cx).abs() < 1e-6, "cx mismatch at {idx}");
        assert!((cy - spec.cy).abs() < 1e-6, "cy mismatch at {idx}");
        assert!((hx - spec.hx).abs() < 1e-5, "hx mismatch at {idx}");
        assert!((hy - spec.hy).abs() < 1e-5, "hy mismatch at {idx}");
    }
}

#[test]
fn packed_gpu_formats_roundtrip_as_normal_finite_floats() {
    for &(a, b) in &[
        (0u32, 0u32),
        (0, AMBIENT_EMPTY_SLOT),
        (12_345, 23_999),
        (AMBIENT_EMPTY_SLOT, AMBIENT_EMPTY_SLOT),
    ] {
        let f = pack_two_field_indices(a, b);
        assert!(f.is_normal() && f > 0.0, "non-normal f32 for ({a}, {b})");
        let bits = f.to_bits();
        assert_eq!(bits & 0x7FFF, a);
        assert_eq!((bits >> 15) - 256, b);
    }

    for &(u, v) in &[(-0.5_f32, -0.5_f32), (0.0, 0.0), (0.25, -0.37), (0.5, 0.5)] {
        let f = pack_mark_uv(u, v);
        assert!(f.is_normal() && f > 0.0);
        let bits = f.to_bits();
        let u_out = (bits & 0x7FFF) as f32 / 32767.0 - 0.5;
        let v_out = ((bits >> 15) - 256) as f32 / 32767.0 - 0.5;
        assert!((u_out - u).abs() < 1e-4);
        assert!((v_out - v).abs() < 1e-4);
    }

    for &(r, a, cy) in &[(0.5_f32, 0.6_f32, 0.0_f32), (1.35, 1.28, 1.0)] {
        let f = pack_mark_rac(r, a, cy);
        assert!(f.is_normal() && f > 0.0);
        let bits = f.to_bits();
        let r_out = (bits & 0x3FF) as f32 * (4.0 / 1023.0);
        let a_out = ((bits >> 10) & 0x3FF) as f32 * (1.5 / 1023.0);
        let cy_out = ((bits >> 20) - 8) as f32 / 255.0;
        assert!((r_out - r).abs() < 0.005);
        assert!((a_out - a).abs() < 0.003);
        assert!((cy_out - cy).abs() < 0.005);
    }

    for &(span, scale, cr, still) in &[
        (116.0_f32, 2.0_f32, 10.0_f32, false),
        (256.0, 1.25, 0.0, true),
    ] {
        let f = pack_mark_meta(span, scale, cr, still);
        assert!(f.is_normal() && f > 0.0);
        let bits = f.to_bits();
        let span_out = (bits & 0xFFF) as f32 * 0.25;
        let scale_out = ((bits >> 12) & 0x1FF) as f32 / 32.0;
        let still_out = ((bits >> 21) & 1) != 0;
        let cr_out = ((bits >> 22) - 4) as f32 * 0.5;
        assert!((span_out - span).abs() < 0.3);
        assert!((scale_out - scale).abs() < 0.04);
        assert_eq!(still_out, still);
        assert!((cr_out - cr).abs() < 0.6);
    }
}

#[test]
fn ambient_clock_matches_euler_ease_out() {
    let base = 4.0f32;
    let cruise = 2.0f32;
    let dt = 0.001f32;
    let mut clock = base;
    let mut life = 1.0f32;
    for step in 0..5000 {
        let elapsed = step as f32 * dt;
        let target = if elapsed < cruise { 1.0 } else { 0.0 };
        life = toward(life, target, AMBIENT_LIFE_DECAY, dt);
        clock += dt * life;
    }
    let analytical = eval_ambient_clock(base, cruise, 5.0);
    assert!(
        (clock - analytical).abs() < 0.003,
        "euler={clock} analytical={analytical}"
    );
}

#[test]
fn packed_dot_roundtrips_radius_alpha_and_rgb() {
    for &(r, a, bokeh) in &[
        (1.25_f32, 0.75_f32, false),
        (0.48_f32, 0.02_f32, false),
        (16.5_f32, 0.12_f32, true),
    ] {
        let packed = pack_radius_alpha(r, a, bokeh);
        assert_eq!(packed < 0.0, bokeh);
        let abs = packed.abs();
        let alpha_q = (abs / 16384.0).floor();
        let r_q = abs - alpha_q * 16384.0;
        let got_a = alpha_q / 1023.0;
        let got_r = r_q / 256.0;
        assert!((got_a - a).abs() < 0.0015, "alpha {a} -> {got_a}");
        assert!((got_r - r).abs() < 0.005, "radius {r} -> {got_r}");
    }

    let rgb = [0.635_f32, 0.467_f32, 1.0_f32];
    let packed = pack_rgb(rgb);
    let r = (packed / 65536.0).floor();
    let rem = packed - r * 65536.0;
    let g = (rem / 256.0).floor();
    let b = rem - g * 256.0;
    assert!((r / 255.0 - rgb[0]).abs() < 0.005);
    assert!((g / 255.0 - rgb[1]).abs() < 0.005);
    assert!((b / 255.0 - rgb[2]).abs() < 0.005);
}

#[test]
fn retina_4k_pointer_coalescing_packing_and_idle_sleep() {
    let mut dots = WelcomeDots::new(test_props());
    let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(2560.0), px(1440.0)));

    // Calm ambient drift uses GPU ambient mode with zero CPU dot collection.
    dots.step_and_collect(bounds, true);
    assert_eq!(dots.field_used, MOST_IN_FIELD);
    assert!(dots.field_perturbed.is_empty());
    assert!(
        dots.draws.is_empty(),
        "ambient frame should not collect CPU draws"
    );
    assert!(
        dots.can_use_gpu_ambient(),
        "calm ambient drift should use zero-draw_roots GPU ambient mode"
    );
    dots.ensure_ambient_field_quads();
    assert!(
        !dots.ambient_field_quads.is_empty()
            && dots.ambient_field_quads.len() < dots.ambient_field_dot_count,
        "ambient field quads should pack surviving particles ({} quads for {} dots)",
        dots.ambient_field_quads.len(),
        dots.ambient_field_dot_count
    );

    let base_t = dots.now();
    for i in 0..200 {
        let pos = point(px(1200.0 + i as f32 * 0.5), px(520.0 + i as f32 * 0.2));
        let _ = dots.handle_mouse_move(pos, bounds);
    }
    assert!(
        dots.wants_full_vsync(),
        "pointer interaction must immediately switch to full native VSync"
    );
    dots.last_frame = Some(base_t - 0.016);
    dots.step_and_collect(bounds, true);
    assert!(
        !dots.field_perturbed.is_empty(),
        "pointer sweep must perturb nearby field particles"
    );
    assert!(
        dots.field_perturbed.len() < dots.field_used / 2,
        "spatial perturbation must stay local ({} of {})",
        dots.field_perturbed.len(),
        dots.field_used
    );

    dots.ensure_packed(bounds, 2.0);
    assert!(
        !dots.draws.is_empty() && !dots.packed.is_empty(),
        "perturbed welcome screen must emit CPU draws and packed quads"
    );

    // Once past until + coast, animation must go completely to sleep.
    dots.until = dots.now() - MAX_COAST_AFTER_UNTIL - 1.0;
    dots.pointer.here = false;
    dots.pointer.seen = 0.0;
    dots.last_frame = Some(dots.now() - 0.016);
    dots.step_and_collect(bounds, true);
    assert!(!dots.awake, "welcome particles must sleep once settled");
}

#[gpui::test]
fn repaint_stays_isolated_without_rerendering_stage(cx: &mut gpui::TestAppContext) {
    struct StageHost {
        dots: Entity<WelcomeDots>,
        renders: Rc<Cell<usize>>,
        focus_a: gpui::FocusHandle,
        focus_b: gpui::FocusHandle,
    }

    impl Render for StageHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            self.renders.set(self.renders.get() + 1);
            gpui::div()
                .relative()
                .size_full()
                .child(
                    gpui::div()
                        .track_focus(&self.focus_a)
                        .tab_stop(true)
                        .tab_index(0),
                )
                .child(
                    gpui::div()
                        .absolute()
                        .inset_0()
                        .child(self.dots.clone().into_element().isolated()),
                )
                .child(mark_placeholder(116.0))
                .child(
                    gpui::div()
                        .track_focus(&self.focus_b)
                        .tab_stop(true)
                        .tab_index(1),
                )
        }
    }

    for scale in [1.0_f32, 1.25, 1.5, 2.0] {
        let renders = Rc::new(Cell::new(0));
        let (host, wcx) = cx.add_window_view(|window, cx| {
            window.set_scale_factor(scale);
            window.resize(size(px(1440.0), px(900.0)));
            let dots = cx.new(|_| WelcomeDots::new(test_props()));
            StageHost {
                dots,
                renders: renders.clone(),
                focus_a: cx.focus_handle().tab_stop(true).tab_index(0),
                focus_b: cx.focus_handle().tab_stop(true).tab_index(1),
            }
        });
        wcx.run_until_parked();
        let baseline_renders = renders.get();
        assert!(baseline_renders >= 1);

        let (dots, focus_a, focus_b) = host.read_with(wcx, |host, _| {
            (
                host.dots.clone(),
                host.focus_a.clone(),
                host.focus_b.clone(),
            )
        });
        for frame in 0..8 {
            dots.update(wcx, |d, _| {
                let now = d.now();
                d.pointer.move_to([600.0 + frame as f32 * 18.0, 320.0], now);
                d.pointer.seen = 1.0;
                d.last_frame = Some(now - 0.016);
                d.awake = true;
            });
            let id = dots.entity_id();
            wcx.update(|_, cx| cx.repaint(id));
            wcx.run_until_parked();
            assert_eq!(
                renders.get(),
                baseline_renders,
                "WelcomeDots animation frame must repaint in isolation without re-rendering parent stage (scale={scale}, frame={frame})"
            );
        }

        // Tab navigation must remain intact after isolated repaints skip TabStopMap rebuild.
        wcx.update(|window, cx| {
            window.focus_next(cx);
            assert_eq!(window.focused(cx), Some(focus_a.clone()));
            window.focus_next(cx);
            assert_eq!(window.focused(cx), Some(focus_b.clone()));
            window.focus_prev(cx);
            assert_eq!(window.focused(cx), Some(focus_a.clone()));
        });
    }
}
