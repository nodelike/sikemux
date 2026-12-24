// A live call's orb: sand on a ringing plate. Each grain is worked out from its number and
// the time alone, so nothing is kept between frames and the orb moves by `globals.time`:
// it starts somewhere on the plate, drifts to the nearest still line of the figure the
// call's state rings, sways there with the voice, and after a few seconds starts again.
// One more rectangle under the grains is the glow, with a haze along the same lines.
//
// instance.bounds: the orb's square, in device pixels
// params[0]: which grain (0 is the glow) + 4096 * device pixels per point * 8,
//            when the state changed, the states, when speech was last heard
//   states: the one before + 8 * the one now + 64 if the theme is dark + 128 to hold still
// params[1]: the figure's two numbers and its turn as the state changed, when the orb appeared
// params[2]: the deep, tint, other and bright inks now, each r * 65536 + g * 256 + b in bytes
// params[3]: the same four as the state changed
//
// `voice/orb.rs` works the figure, the turn and the swell of heard speech out the same way
// when a state changes or words are heard.

struct GlobalParams {
    viewport_size: vec2<f32>,
    premultiplied_alpha: u32,
    time: f32,
}

struct ShaderInstance {
    bounds: vec4<f32>,
    clip: vec4<f32>,
    image: vec4<f32>,
    params: array<vec4<f32>, 4>,
}

@group(0) @binding(0) var<uniform> globals: GlobalParams;
@group(1) @binding(0) var<storage, read> instances: array<ShaderInstance>;

struct Varying {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) instance: u32,
    // A grain: its middle, radius and 0, or 1 for a soft one. The glow: the orb's middle, its radius and 2.
    @location(1) @interpolate(flat) shape: vec4<f32>,
    // A grain: its ink and how solid it is. The glow: the tint and how solid the middle is.
    @location(2) @interpolate(flat) ink: vec4<f32>,
    // The glow alone: the figure's two numbers, its turn, the energy.
    @location(3) @interpolate(flat) plate: vec4<f32>,
    // The glow alone: the bright ink and the time.
    @location(4) @interpolate(flat) light: vec4<f32>,
    // The glow alone: the other ink and how far the ring of an interruption has spread, or -1.
    @location(5) @interpolate(flat) ring: vec4<f32>,
    // How far the orb has faded in.
    @location(6) @interpolate(flat) appears: f32,
}

const TURN: f32 = 6.2831853;
const PI: f32 = 3.14159265;

const LISTENING: u32 = 0u;
const THINKING: u32 = 1u;
const SPEAKING: u32 = 2u;
const INTERRUPTED: u32 = 3u;
const MUTED: u32 = 4u;

// How many grains in a hundred never settle on a line.
const DUST: f32 = 0.2;
// How much of the plate's radius the square's half side is: the rest is room for the glow.
const PLATE: f32 = 0.8;
// How long heard speech takes to swell, in seconds, and how fast it dies away after.
const HEARD_RISES: f32 = 0.16;
const HEARD_FADES: f32 = 2.2;

fn orb_rgb(packed: f32) -> vec3<f32> {
    let r = floor(packed * (1.0 / 65536.0));
    let rest = packed - r * 65536.0;
    let g = floor(rest * (1.0 / 256.0));
    return vec3<f32>(r, g, rest - g * 256.0) * (1.0 / 255.0);
}

fn orb_roll(seed: u32) -> f32 {
    var v = seed * 747796405u + 2891336453u;
    v = ((v >> ((v >> 28u) + 4u)) ^ v) * 277803737u;
    v = (v >> 22u) ^ v;
    return f32(v >> 8u) * (1.0 / 16777216.0);
}

// The figures a state rings, one after another.
fn orb_figure(state: u32, turn: u32) -> vec2<f32> {
    if (state == THINKING) {
        let at = turn % 4u;
        if (at == 0u) {
            return vec2<f32>(2.0, 3.0);
        }
        if (at == 1u) {
            return vec2<f32>(3.0, 4.0);
        }
        if (at == 2u) {
            return vec2<f32>(2.0, 5.0);
        }
        return vec2<f32>(4.0, 5.0);
    }
    if (state == SPEAKING) {
        let at = turn % 3u;
        if (at == 0u) {
            return vec2<f32>(4.0, 7.0);
        }
        if (at == 1u) {
            return vec2<f32>(5.0, 6.0);
        }
        return vec2<f32>(3.0, 7.0);
    }
    if (state == INTERRUPTED) {
        return vec2<f32>(1.0, 4.0);
    }
    return vec2<f32>(3.0, 5.0);
}

// How long a state stays on one figure, in seconds.
fn orb_figure_lasts(state: u32) -> f32 {
    if (state == THINKING) {
        return 1.3;
    }
    if (state == SPEAKING) {
        return 1.8;
    }
    return 100000.0;
}

// The figure `since` seconds into a state that began on `before`.
fn orb_shape(state: u32, since: f32, before: vec2<f32>) -> vec2<f32> {
    let lasts = orb_figure_lasts(state);
    let turn = u32(floor(since / lasts));
    let into = since - f32(turn) * lasts;
    var last = before;
    if (turn > 0u) {
        last = orb_figure(state, turn - 1u);
    }
    return mix(last, orb_figure(state, turn), smoothstep(0.0, 0.9, into));
}

// How fast a state turns the plate, in radians a second.
fn orb_spin(state: u32) -> f32 {
    if (state == THINKING) {
        return 0.5;
    }
    if (state == MUTED) {
        return 0.01;
    }
    return 0.04;
}

// How much of its swell speech heard `ago` seconds back still has.
fn orb_heard(ago: f32) -> f32 {
    if (ago < HEARD_RISES) {
        let rise = sin(ago * (0.5 * PI / HEARD_RISES));
        return rise * rise;
    }
    return exp(-(ago - HEARD_RISES) * HEARD_FADES);
}

// How loud a state is, 0 to 1. Nothing measures the voices yet, so speaking takes the rhythm
// of speech, and listening swells for a moment whenever words were just heard.
fn orb_level(state: u32, time: f32, heard: f32) -> f32 {
    if (state == SPEAKING) {
        let syllables = 0.5 + 0.5 * sin(time * 9.1 + 2.0 * sin(time * 2.3));
        let phrase = 0.6 + 0.4 * sin(time * 1.3 + 1.0);
        return 0.25 + 0.6 * syllables * syllables * phrase;
    }
    if (state == THINKING) {
        return 0.08;
    }
    if (state == INTERRUPTED) {
        return 0.5;
    }
    if (state == MUTED) {
        return 0.0;
    }
    return 0.12 + 0.05 * sin(time * 1.1) + 0.55 * orb_heard(heard);
}

// How much a state shakes the sand.
fn orb_energy(state: u32, level: f32, since: f32) -> f32 {
    if (state == THINKING) {
        return 0.16;
    }
    if (state == INTERRUPTED) {
        return max(0.35, 1.0 - since);
    }
    if (state == MUTED) {
        return 0.02;
    }
    return 0.22 + level * 0.95;
}

// The plate's height at a place and its slope there. Sand rests where the height is zero;
// a ripple from the middle, as tall as `swell`, bends those lines with the voice.
fn orb_plate(at: vec2<f32>, figure: vec2<f32>, swell: f32, time: f32) -> vec3<f32> {
    let n = figure.x * PI;
    let m = figure.y * PI;
    let cnu = cos(n * at.x);
    let snu = sin(n * at.x);
    let cmv = cos(m * at.y);
    let smv = sin(m * at.y);
    let cmu = cos(m * at.x);
    let smu = sin(m * at.x);
    let cnv = cos(n * at.y);
    let snv = sin(n * at.y);
    let far = length(at) + 0.0001;
    let phase = 9.0 * far - time * 2.2;
    let pushed = -swell * 9.0 * sin(phase) / far;
    return vec3<f32>(
        cnu * cmv - cmu * cnv + swell * cos(phase),
        -n * snu * cmv + m * smu * cnv + pushed * at.x,
        -m * cnu * smv + n * cmu * snv + pushed * at.y,
    );
}

// What the whole orb is doing at this moment.
struct Now {
    grain: u32,
    scale: f32,
    time: f32,
    since: f32,
    shown: f32,
    state: u32,
    dark: bool,
    figure: vec2<f32>,
    turn: f32,
    level: f32,
    energy: f32,
    deep: vec3<f32>,
    tint: vec3<f32>,
    other: vec3<f32>,
    bright: vec3<f32>,
}

fn orb_now(instance: u32) -> Now {
    let p0 = instances[instance].params[0];
    let p1 = instances[instance].params[1];
    let p2 = instances[instance].params[2];
    let p3 = instances[instance].params[3];
    let first = u32(p0.x);
    let states = u32(p0.z);
    let was = states & 7u;
    let state = (states >> 3u) & 7u;
    var now: Now;
    now.grain = first & 4095u;
    now.scale = f32(first >> 12u) * 0.125;
    now.state = state;
    now.dark = (states & 64u) != 0u;
    // Held still, the orb shows a state as it looks once it has settled.
    let still = (states & 128u) != 0u;
    now.time = select(globals.time, p0.y + 4.0, still);
    now.since = max(now.time - p0.y, 0.0);
    now.shown = select(max(now.time - p1.w, 0.0), 10.0, still);
    now.figure = orb_shape(state, now.since, p1.xy);
    let fast = orb_spin(state);
    now.turn = p1.z + fast * now.since + (orb_spin(was) - fast) * (1.0 - exp(-3.0 * now.since)) / 3.0;
    let changing = smoothstep(0.0, 0.6, now.since);
    let heard = select(max(now.time - p0.w, 0.0), 10.0, still);
    let level_was = orb_level(was, now.time, heard);
    let level = orb_level(state, now.time, heard);
    now.level = mix(level_was, level, changing);
    now.energy = mix(orb_energy(was, level_was, 1.0), orb_energy(state, level, now.since), changing);
    now.deep = mix(orb_rgb(p3.x), orb_rgb(p2.x), changing);
    now.tint = mix(orb_rgb(p3.y), orb_rgb(p2.y), changing);
    now.other = mix(orb_rgb(p3.z), orb_rgb(p2.z), changing);
    now.bright = mix(orb_rgb(p3.w), orb_rgb(p2.w), changing);
    return now;
}

@vertex
fn vs_main(@builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> Varying {
    let bounds = instances[instance].bounds;
    let now = orb_now(instance);
    let middle = bounds.xy + 0.5 * bounds.zw;
    let radius = 0.5 * min(bounds.z, bounds.w) * PLATE * (1.0 + 0.07 * now.level);
    let appears = smoothstep(0.0, 0.4, now.shown);
    let swell = 0.22 * now.energy;
    let corner = vec2<f32>(f32(vertex & 1u), f32((vertex >> 1u) & 1u));

    var out: Varying;
    out.instance = instance;
    out.plate = vec4<f32>(now.figure, now.turn, now.energy);
    out.light = vec4<f32>(now.bright, now.time);
    out.ring = vec4<f32>(now.other, select(-1.0, now.since, now.state == INTERRUPTED && now.since < 1.0));
    out.appears = appears;

    if (now.grain == 0u) {
        let glow = select(0.05, 0.1, now.dark) + 0.14 * now.level;
        out.shape = vec4<f32>(middle, radius, 2.0);
        out.ink = vec4<f32>(now.tint, glow * appears);
        let device = bounds.xy + corner * bounds.zw;
        let ndc = device / globals.viewport_size * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0);
        out.position = vec4<f32>(ndc, 0.0, 1.0);
        return out;
    }

    let id = now.grain;
    let s1 = orb_roll(id * 5u);
    let s2 = orb_roll(id * 5u + 1u);
    let s3 = orb_roll(id * 5u + 2u);
    let s4 = orb_roll(id * 5u + 3u);
    let s5 = orb_roll(id * 5u + 4u);

    // Each grain lives a few seconds, then starts again from another place.
    let lives = mix(5.0, 11.0, s1);
    let lived = now.time / lives + s2;
    let life = u32(floor(lived));
    let age = fract(lived) * lives;
    let across = orb_roll(id * 977u + life * 7919u);
    let around = orb_roll(id * 1181u + life * 104729u + 13u) * TURN;
    let home = vec2<f32>(cos(around), sin(around)) * sqrt(across) * 0.96;

    var at = home;
    for (var i = 0; i < 4; i++) {
        let here = orb_plate(at, now.figure, swell, now.time);
        at -= here.yz * (here.x / (dot(here.yz, here.yz) + 4.0)) * 0.8;
    }
    let settles = select(1.0, 0.35 + 0.5 * s4, s3 < DUST);
    at = mix(home, at, (1.0 - exp(-min(age, now.shown) * 3.2)) * settles);
    let height = orb_plate(at, now.figure, swell, now.time).x;
    let sway = (0.004 + 0.05 * now.energy) * (abs(height) + 0.18) * 0.5;
    at += sway * vec2<f32>(
        sin(now.time * (2.1 + 3.0 * s3) + s1 * TURN) + sin(now.time * (4.3 + 2.0 * s4) + s2 * TURN),
        cos(now.time * (2.6 + 3.0 * s4) + s2 * TURN) + sin(now.time * (3.7 + 2.0 * s1) + s3 * TURN),
    );
    let far = length(at);
    at *= min(1.0, 0.97 / max(far, 0.0001));
    let on_line = exp(-(height * height) / 0.09);

    let turned = vec2<f32>(cos(now.turn), sin(now.turn));
    let placed = vec2<f32>(at.x * turned.x - at.y * turned.y, at.x * turned.y + at.y * turned.x);

    // Lit from the top left, as the grains of a shared page's picture are.
    let lit = clamp(0.5 - placed.x * 0.28 - placed.y * 0.45 + (s4 - 0.5) * 0.3, 0.0, 1.0);
    let rim = max(0.0, (placed.x + placed.y) * 0.55);
    var ink = mix(mix(now.deep, now.tint, min(lit * 2.0, 1.0)), now.bright, max(lit * 2.0 - 1.0, 0.0));
    ink = mix(ink, now.other, min(0.85, rim));
    ink = mix(ink, now.bright, on_line * (0.08 + 0.3 * now.energy) * s1);

    let fades = smoothstep(0.0, 0.35, age)
        * (1.0 - smoothstep(lives - 0.5, lives, age))
        * (1.0 - smoothstep(0.86, 1.0, min(far, 0.97)))
        * appears;
    var solid = select(0.36, 0.62 + 0.38 * lit, on_line > 0.4) * fades;
    var size = (0.4 + 0.42 * s2 * s2 * s2) * (1.0 + 0.12 * now.level) * now.scale;
    var soft = 0.0;
    if (s5 > 0.985) {
        solid = (0.07 + 0.06 * s4) * fades;
        size = (2.2 + 2.6 * s2) * now.scale;
        soft = 1.0;
    }
    if (solid <= 0.003) {
        out.shape = vec4<f32>(0.0);
        out.ink = vec4<f32>(0.0);
        out.position = vec4<f32>(0.0, 0.0, 0.0, 1.0);
        return out;
    }

    let spot = middle + placed * radius;
    let half = size * (1.0 + 0.75 * soft) + 1.0;
    out.shape = vec4<f32>(spot, size, soft);
    out.ink = vec4<f32>(ink, solid);
    let device = spot + (corner * 2.0 - 1.0) * half;
    let ndc = device / globals.viewport_size * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0);
    out.position = vec4<f32>(ndc, 0.0, 1.0);
    return out;
}

@fragment
fn fs_main(input: Varying) -> @location(0) vec4<f32> {
    let clip = instances[input.instance].clip;
    let device = input.position.xy;
    if (any(device < clip.xy) || any(device >= clip.xy + clip.zw)) {
        discard;
    }

    var color = input.ink.rgb;
    var solid = 0.0;
    if (input.shape.w < 1.5) {
        let size = input.shape.z;
        let past = distance(device, input.shape.xy) - size;
        if (input.shape.w > 0.5) {
            let cover = 1.0 - smoothstep(-size, size * 0.75, past);
            solid = input.ink.a * cover * sqrt(cover);
        } else {
            solid = input.ink.a * (1.0 - smoothstep(-0.55, 0.55, past));
        }
    } else {
        let off = (device - input.shape.xy) / input.shape.z;
        let far = length(off);
        let turned = vec2<f32>(cos(input.plate.z), sin(input.plate.z));
        let at = vec2<f32>(off.x * turned.x + off.y * turned.y, off.y * turned.x - off.x * turned.y);
        let energy = input.plate.w;
        let height = orb_plate(at, input.plate.xy, 0.22 * energy, input.light.w).x;
        let haze = exp(-(height * height) / 0.1764) * (1.0 - smoothstep(0.7, 1.0, far));
        solid = input.ink.a * pow(clamp(1.0 - far / 1.25, 0.0, 1.0), 1.6)
            + haze * (0.05 + 0.1 * energy) * input.appears;
        color = mix(input.ink.rgb, input.light.rgb, haze * 0.25);
        if (input.ring.w >= 0.0) {
            let spread = input.ring.w;
            let apart = (far - (0.35 + 0.85 * spread)) / 0.04;
            let band = exp(-apart * apart) * (1.0 - spread) * 0.5;
            color = mix(color, input.ring.rgb, band / max(solid + band, 0.0001));
            solid += band;
        }
    }

    if (solid <= 0.002) {
        discard;
    }
    solid = min(solid, 1.0);
    if (globals.premultiplied_alpha != 0u) {
        return vec4<f32>(color * solid, solid);
    }
    return vec4<f32>(color, solid);
}
