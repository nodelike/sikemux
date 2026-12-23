//! What voice draws of the sound itself: a live call's orb of sand on a ringing plate, the
//! bars beside a minimized call's name, and the strip of them under dictated words. The
//! graphics card works each out from the time alone (`voice_orb.wgsl`, `voice_bars.wgsl`), so
//! to move them the window shows its last frame again with the clock moved on: no view is
//! rendered, laid out or painted, and it stops as soon as none of them is in sight.

use std::collections::HashMap;
use std::f32::consts::{FRAC_2_PI, TAU};
#[cfg(feature = "drive")]
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use gpui::{
    canvas, div, point, px, size, App, Bounds, Global, Hsla, IntoElement, ParentElement, Pixels,
    RawShaderProgram, Rgba, Styled, Window, WindowId,
};
use sikemux_view::voice::VoiceCallPhase;

use crate::theme::Tokens;
use crate::ui::shader_program;
use crate::ui::welcome_dots::Palette;

static ORB: RawShaderProgram = shader_program!("voice_orb");
static BARS: RawShaderProgram = shader_program!("voice_bars");

/// How many grains of sand the orb has; its shader tells 4095 apart.
const GRAINS: u32 = 2400;
/// How long a state takes to turn into the next, in seconds.
const CHANGES_FOR: f32 = 0.6;
/// How long heard words take to swell the orb, and how fast the swell dies away after.
const HEARD_RISES: f32 = 0.16;
const HEARD_FADES: f32 = 2.2;
/// A bar's width and the gap to the next, in points.
const BAR_WIDE: f32 = 2.5;
const BAR_GAP: f32 = 2.;
/// How long a strip's bar stands for, and how long words are taken to go on after some are heard.
const BAR_SECONDS: f32 = 0.055;
const SPEECH_GOES_ON: Duration = Duration::from_millis(650);
/// How many of a strip's bars the graphics card is handed at once: few enough that three
/// stretches of speech cover their time.
const RUN: usize = 24;
/// How long a stretch's bars take to sink once it is over.
const SINKS_FOR: f32 = 0.2;

/// Formats elapsed milliseconds as `M:SS` (e.g. `0:14`, `2:05`).
pub fn format_elapsed_ms(elapsed_ms: u64) -> String {
    let total_secs = elapsed_ms / 1_000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins}:{secs:02}")
}

/// The still glyph of a voice: a few upright bars of the heights given.
pub fn waveform_bars(heights: &[f32], bar_width: f32, gap: f32, color: Hsla) -> impl IntoElement {
    div().flex().items_center().gap(px(gap)).children(
        (heights.iter()).map(|tall| div().w(px(bar_width)).h(px(*tall)).rounded_full().bg(color)),
    )
}

/// What moves, the smoother first.
#[derive(Clone, Copy)]
pub enum Moves {
    Orb,
    Bars,
}

impl Moves {
    fn every(self) -> Duration {
        match self {
            Moves::Orb => Duration::from_micros(16_600),
            Moves::Bars => Duration::from_micros(33_300),
        }
    }
}

/// How long after it was last painted something is still taken to be in sight. Each is painted
/// again every second for its timer, so this spans a second that comes late on a busy machine.
const IN_SIGHT: Duration = Duration::from_millis(2500);
/// How much sooner than asked a frame may come, so a display's own beat is never skipped.
const EARLY: Duration = Duration::from_millis(3);

#[derive(Default)]
struct Moving {
    windows: HashMap<WindowId, Pump>,
}

impl Global for Moving {}

#[derive(Default)]
struct Pump {
    /// Until when the orb and the bars are taken to be in sight.
    orb: Option<Instant>,
    bars: Option<Instant>,
    asked: bool,
    shown: Option<Instant>,
}

impl Pump {
    fn until(&mut self, moves: Moves) -> &mut Option<Instant> {
        match moves {
            Moves::Orb => &mut self.orb,
            Moves::Bars => &mut self.bars,
        }
    }
}

#[cfg(feature = "drive")]
static FRAMES_MOVED: AtomicU64 = AtomicU64::new(0);

/// How many frames have been shown again to move the orb or the bars.
#[cfg(feature = "drive")]
pub fn frames_moved() -> u64 {
    FRAMES_MOVED.load(Ordering::Relaxed)
}

/// Keeps the window's shaders moving for something just painted with them.
fn keep_moving(moves: Moves, window: &mut Window, cx: &mut App) {
    if cx.reduce_motion() || !(window.is_window_active() && window.is_visible()) {
        return;
    }
    let pump = (cx.default_global::<Moving>().windows)
        .entry(window.window_handle().window_id())
        .or_default();
    *pump.until(moves) = Some(Instant::now() + IN_SIGHT);
    if !pump.asked {
        pump.asked = true;
        window.on_next_frame(next_frame);
    }
}

/// Stops moving the window's shaders for `moves` at once, as what it draws goes out of sight.
pub fn rest(moves: Moves, window: &Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    if let Some(pump) = cx.default_global::<Moving>().windows.get_mut(&id) {
        *pump.until(moves) = None;
    }
}

fn next_frame(window: &mut Window, cx: &mut App) {
    let in_front = window.is_window_active() && window.is_visible();
    let id = window.window_handle().window_id();
    let Some(pump) = cx.default_global::<Moving>().windows.get_mut(&id) else {
        return;
    };
    pump.asked = false;
    let now = Instant::now();
    let every = [Moves::Orb, Moves::Bars]
        .into_iter()
        .filter(|moves| pump.until(*moves).is_some_and(|until| now < until))
        .map(Moves::every)
        .min();
    let Some(every) = every.filter(|_| in_front) else {
        return;
    };
    if pump
        .shown
        .is_none_or(|shown| now.duration_since(shown) + EARLY >= every)
    {
        pump.shown = Some(now);
        window.present_shaders();
        #[cfg(feature = "drive")]
        FRAMES_MOVED.fetch_add(1, Ordering::Relaxed);
    }
    pump.asked = true;
    window.on_next_frame(next_frame);
}

/// The states `voice_orb.wgsl` knows, by its numbers.
#[derive(Clone, Copy, PartialEq)]
enum State {
    Listening,
    Thinking,
    Speaking,
    Interrupted,
    Muted,
}

impl State {
    fn of(phase: VoiceCallPhase) -> Self {
        match phase {
            VoiceCallPhase::Listening => State::Listening,
            VoiceCallPhase::Thinking => State::Thinking,
            VoiceCallPhase::Speaking => State::Speaking,
            VoiceCallPhase::BargeIn => State::Interrupted,
            VoiceCallPhase::Muted => State::Muted,
        }
    }

    /// The figure the state rings on its `turn`th go.
    fn figure(self, turn: usize) -> [f32; 2] {
        match self {
            State::Thinking => match turn % 4 {
                0 => [2., 3.],
                1 => [3., 4.],
                2 => [2., 5.],
                _ => [4., 5.],
            },
            State::Speaking => match turn % 3 {
                0 => [4., 7.],
                1 => [5., 6.],
                _ => [3., 7.],
            },
            State::Interrupted => [1., 4.],
            State::Listening | State::Muted => [3., 5.],
        }
    }

    /// How long the state stays on one figure, in seconds.
    fn figure_lasts(self) -> f32 {
        match self {
            State::Thinking => 1.3,
            State::Speaking => 1.8,
            _ => 100_000.,
        }
    }

    /// The figure `since` seconds into the state, which began on `before`.
    fn shape(self, since: f32, before: [f32; 2]) -> [f32; 2] {
        let turn = (since / self.figure_lasts()).floor();
        let into = since - turn * self.figure_lasts();
        let turn = turn as usize;
        let last = match turn {
            0 => before,
            _ => self.figure(turn - 1),
        };
        let next = self.figure(turn);
        let share = smoothstep(0., 0.9, into);
        [mix(last[0], next[0], share), mix(last[1], next[1], share)]
    }

    /// How fast the state turns the plate, in radians a second.
    fn spin(self) -> f32 {
        match self {
            State::Thinking => 0.5,
            State::Muted => 0.01,
            _ => 0.04,
        }
    }

    /// The deep, tint, other and bright inks of the state's sand.
    fn inks(self, cx: &App) -> [[f32; 3]; 4] {
        let sand = Palette::from_app(cx);
        let t = Tokens::get(cx);
        let parts = |ink: Hsla| {
            let ink = ink.to_rgb();
            [ink.r, ink.g, ink.b]
        };
        match self {
            State::Muted => [
                parts(t.text_disabled),
                parts(t.text_tertiary),
                parts(t.text_tertiary),
                parts(t.text_secondary),
            ],
            State::Interrupted => [sand.deep, sand.tint, parts(t.warn), sand.bright],
            _ => [sand.deep, sand.tint, sand.alt, sand.bright],
        }
    }
}

fn mix(a: f32, b: f32, share: f32) -> f32 {
    a + (b - a) * share
}

fn smoothstep(low: f32, high: f32, at: f32) -> f32 {
    let share = ((at - low) / (high - low)).clamp(0., 1.);
    share * share * (3. - 2. * share)
}

/// How much of its swell speech heard `ago` seconds back still has.
fn heard_swell(ago: f32) -> f32 {
    if ago < 0. {
        0.
    } else if ago < HEARD_RISES {
        (ago * 0.25 * TAU / HEARD_RISES).sin().powi(2)
    } else {
        (-(ago - HEARD_RISES) * HEARD_FADES).exp()
    }
}

/// Where a call's orb is in its motion. The shader moves it by the time alone from what is
/// kept here, and each change of state starts from wherever the last had brought it, worked
/// out as `voice_orb.wgsl` does.
#[derive(Default)]
pub struct Orb {
    shown: Option<Shown>,
}

struct Shown {
    state: State,
    was: State,
    /// When the state changed, the orb appeared and words were last heard, on the shaders' clock.
    changed: f32,
    appeared: f32,
    heard: f32,
    /// The figure and the plate's turn as the state changed.
    figure: [f32; 2],
    turn: f32,
    inks: [[f32; 3]; 4],
    inks_were: [[f32; 3]; 4],
}

impl Shown {
    fn turn_to(&mut self, state: State, inks: [[f32; 3]; 4], now: f32) {
        let since = now - self.changed;
        let fast = self.state.spin();
        self.turn =
            (self.turn + fast * since + (self.was.spin() - fast) * (1. - (-3. * since).exp()) / 3.)
                % TAU;
        self.figure = self.state.shape(since, self.figure);
        let changed = smoothstep(0., CHANGES_FOR, since);
        for (was, now) in self.inks_were.iter_mut().zip(self.inks) {
            for (was, now) in was.iter_mut().zip(now) {
                *was = mix(*was, now, changed);
            }
        }
        (self.was, self.state, self.inks, self.changed) = (self.state, state, inks, now);
    }

    /// Swells for words heard at `at`, rising on from whatever swell the last left.
    fn hear(&mut self, at: f32) {
        let left = heard_swell(at - self.heard);
        self.heard = at - HEARD_RISES * FRAC_2_PI * left.sqrt().asin();
    }
}

impl Orb {
    /// Forgets the motion, so the orb gathers afresh when it is next shown.
    pub fn hide(&mut self, window: &Window, cx: &mut App) {
        self.shown = None;
        rest(Moves::Orb, window, cx);
    }

    /// The orb of a call in `phase`, `side` points across, swelling for words that came in at
    /// `heard`.
    pub fn show(
        &mut self,
        phase: VoiceCallPhase,
        heard: Option<Instant>,
        side: f32,
        window: &Window,
        cx: &App,
    ) -> impl IntoElement {
        let now = window.shader_time();
        let state = State::of(phase);
        let inks = state.inks(cx);
        let shown = self.shown.get_or_insert_with(|| Shown {
            state,
            was: state,
            changed: now - 10.,
            appeared: now,
            heard: now - 60.,
            figure: state.figure(0),
            turn: 0.,
            inks,
            inks_were: inks,
        });
        if shown.state != state {
            shown.turn_to(state, inks, now);
        } else if shown.inks != inks {
            (shown.inks, shown.inks_were) = (inks, inks);
        }
        if let Some(heard) = heard {
            shown.hear(now - heard.elapsed().as_secs_f32());
        }

        let still = cx.reduce_motion();
        let dark = Tokens::get(cx).dark;
        let packed = |ink: [f32; 3]| {
            let byte = |part: f32| (part.clamp(0., 1.) * 255.).round();
            byte(ink[0]) * 65536. + byte(ink[1]) * 256. + byte(ink[2])
        };
        let mut params = [0.; gpui::RAW_SHADER_PARAMS];
        params[..8].copy_from_slice(&[
            4096. * (window.scale_factor() * 8.).round(),
            shown.changed,
            (shown.was as u32 + 8 * shown.state as u32 + 64 * dark as u32 + 128 * still as u32)
                as f32,
            shown.heard,
            shown.figure[0],
            shown.figure[1],
            shown.turn,
            shown.appeared,
        ]);
        for (slot, ink) in params[8..]
            .iter_mut()
            .zip(shown.inks.into_iter().chain(shown.inks_were))
        {
            *slot = packed(ink);
        }
        canvas(
            |_, _, _| {},
            move |bounds, (), window, cx| {
                // One layer, so the glow and every grain go to the graphics card in one call.
                window.paint_layer(bounds, |window| {
                    for grain in 0..=GRAINS {
                        let mut one = params;
                        one[0] += grain as f32;
                        let _ = window.paint_raw_shader(bounds, &ORB, one, None);
                    }
                });
                keep_moving(Moves::Orb, window, cx);
            },
        )
        .size(px(side))
    }
}

/// A speaking call's orb on its own, for `ground_bench` to time.
#[cfg(feature = "drive")]
pub fn alone(side: f32, window: &Window, cx: &App) -> impl IntoElement {
    Orb::default().show(VoiceCallPhase::Speaking, None, side, window, cx)
}

/// The stretches of time in which words were being heard, the last twelve, for a strip of bars.
#[derive(Clone, Default, PartialEq)]
pub struct Speech {
    stretches: [Option<(Instant, Instant)>; 12],
}

impl Speech {
    /// Notes that words came in just now.
    pub fn hear(&mut self) {
        let now = Instant::now();
        let until = now + SPEECH_GOES_ON;
        match self.stretches.iter_mut().rev().flatten().next() {
            Some((_, ended)) if now <= *ended + Duration::from_millis(200) => *ended = until,
            _ => self.begin((now, until)),
        }
    }

    fn begin(&mut self, stretch: (Instant, Instant)) {
        self.stretches.rotate_left(1);
        if let Some(newest) = self.stretches.last_mut() {
            *newest = Some(stretch);
        }
    }

    /// When words last came in.
    pub fn last(&self) -> Option<Instant> {
        let (_, ended) = self.stretches.last().copied().flatten()?;
        Some(ended - SPEECH_GOES_ON)
    }

    /// Speech as a film stages it: words heard from now on. A film's window keeps no shader
    /// clock, so its pictures cannot place a pause.
    #[cfg(feature = "drive")]
    pub fn staged() -> Self {
        let now = Instant::now();
        let mut speech = Self::default();
        speech.begin((now, now + Duration::from_secs(600)));
        speech
    }
}

/// Paints `count` bars from the left of `bounds` in `ink`. What moves them is `voice`, as
/// `voice_bars.wgsl` takes it.
fn paint_bars(
    bounds: Bounds<Pixels>,
    count: usize,
    ink: Rgba,
    voice: [f32; 8],
    window: &mut Window,
) {
    let mut params = [0.; gpui::RAW_SHADER_PARAMS];
    params[..8].copy_from_slice(&[
        count as f32,
        BAR_WIDE,
        BAR_GAP,
        window.scale_factor(),
        ink.r,
        ink.g,
        ink.b,
        ink.a,
    ]);
    params[8..].copy_from_slice(&voice);
    let _ = window.paint_raw_shader(bounds, &BARS, params, None);
}

/// The five bars beside a minimized call's name, swinging while the call is `lively`.
pub fn call_bars(ink: Hsla, lively: bool, cx: &App) -> impl IntoElement {
    let moves = lively && !cx.reduce_motion();
    let ink = ink.to_rgb();
    canvas(
        |_, _, _| {},
        move |bounds, (), window, cx| {
            let voice = [0., f32::from(moves), 0., 0., 0., 0., 0., 0.];
            paint_bars(bounds, 5, ink, voice, window);
            if moves {
                keep_moving(Moves::Bars, window, cx);
            }
        },
    )
    .w(px(5. * (BAR_WIDE + BAR_GAP) - BAR_GAP))
    .h(px(16.))
}

/// The strip under dictated words, as wide as the room it is given: a bar for each
/// `BAR_SECONDS` back from now, the newest on the right, tall where `speech` has words heard.
pub fn speech_strip(speech: &Speech, ink: Hsla, cx: &App) -> impl IntoElement {
    let stretches = speech.stretches;
    let moves = !cx.reduce_motion() && stretches.iter().any(Option::is_some);
    let ink = ink.to_rgb();
    let pitch = BAR_WIDE + BAR_GAP;
    canvas(
        |_, _, _| {},
        move |bounds, (), window, cx| {
            let room = ((bounds.size.width / px(1.) + BAR_GAP) / pitch + 0.01).floor() as usize;
            let (now, shader_now) = (Instant::now(), window.shader_time());
            let on_clock = |at: Instant| match at.checked_duration_since(now) {
                Some(ahead) => shader_now + ahead.as_secs_f32(),
                None => shader_now - now.duration_since(at).as_secs_f32(),
            };
            let heard = stretches
                .map(|stretch| stretch.map(|(began, ended)| (on_clock(began), on_clock(ended))));
            for first in (0..room).step_by(RUN) {
                let count = RUN.min(room - first);
                let newer = room - first - count;
                let oldest = shader_now - (newer + count) as f32 * BAR_SECONDS;
                let mut voice = [0.; 8];
                voice[0] = BAR_SECONDS;
                voice[1] = newer as f32;
                let shown =
                    (heard.iter().flatten()).filter(|(_, ended)| ended + SINKS_FOR > oldest);
                for (slot, (began, ended)) in voice[2..].chunks_mut(2).zip(shown) {
                    if let [from, to] = slot {
                        (*from, *to) = (*began, *ended);
                    }
                }
                let run = Bounds::new(
                    bounds.origin + point(px(first as f32 * pitch), px(0.)),
                    size(px(count as f32 * pitch), bounds.size.height),
                );
                paint_bars(run, count, ink, voice, window);
            }
            if moves {
                keep_moving(Moves::Bars, window, cx);
            }
        },
    )
    .flex_1()
    .min_w_0()
    .h(px(24.))
}
