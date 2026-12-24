// A row of upright rounded bars that stand for a voice, moved by `globals.time` alone. Beside
// a minimized call each bar swings in its own time. Under dictated words the row is the last
// few seconds of speech, the newest bar on the right, tall where words were being heard.
//
// params[0]: how many bars, a bar's width and the gap to the next in points, device pixels
//            per point
// params[1]: the ink and how solid it is
// params[2]: how many seconds one bar stands for, or 0 to swing; then how lively the swing is,
//            0 to 1, or for speech how many newer bars stand to the right of these; then when
//            the first stretch of speech began and ended
// params[3]: the same for the second and third stretches
//
// A wide strip of speech is drawn as several of these side by side, a few bars each, so each
// has only the stretches its own bars pass through.
//
// Nothing measures the microphone yet, so a stretch is when the recognizer was hearing
// words, and the heights within it take the rhythm of speech. A bar of speech is fainter the
// shorter it is, so a pause is a quiet row of dots.

fn bars_roll(seed: f32) -> f32 {
    return fract(sin(seed * 12.9898) * 43758.5453);
}

// How much a moment falls within the stretch of speech from `began` to `ended`.
fn bars_spoken(moment: f32, began: f32, ended: f32) -> f32 {
    if (ended <= began) {
        return 0.0;
    }
    return smoothstep(began - 0.06, began + 0.08, moment)
        * (1.0 - smoothstep(ended - 0.05, ended + 0.18, moment));
}

@fragment
fn fs_main(input: Varying) -> @location(0) vec4<f32> {
    let shader = instances[input.instance];
    let device = input.position.xy;
    if (any(device < shader.clip.xy) || any(device >= shader.clip.xy + shader.clip.zw)) {
        discard;
    }
    let setup = shader.params[0];
    let scale = setup.w;
    let size = shader.bounds.zw / scale;
    let local = (device - shader.bounds.xy) / scale;
    let pitch = setup.y + setup.z;
    let bar = floor(local.x / pitch);
    if (bar >= setup.x) {
        discard;
    }

    let voice = shader.params[2];
    var tall = 0.0;
    var strong = 1.0;
    if (voice.x > 0.0) {
        let slot = floor(globals.time / voice.x) - (voice.y + setup.x - 1.0 - bar);
        let moment = (slot + 0.5) * voice.x;
        let later = shader.params[3];
        let spoken = max(
            bars_spoken(moment, voice.z, voice.w),
            max(bars_spoken(moment, later.x, later.y), bars_spoken(moment, later.z, later.w)),
        );
        let syllables = max(0.0, sin(moment * 10.5 + 2.2 * sin(moment * 2.7 + 1.0)));
        let phrase = 0.55 + 0.45 * sin(moment * 1.3 + 1.0);
        let loud = (0.3 + 0.7 * syllables * phrase) * (0.55 + 0.45 * bars_roll(slot));
        tall = clamp(spoken * loud * 1.25, 0.1, 1.0);
        strong = mix(0.5, 1.0, smoothstep(0.1, 0.55, tall));
    } else {
        let swing = 0.5 + 0.5 * sin(globals.time * (5.6 + 1.9 * bars_roll(bar + 3.0)) + bar * 1.7);
        let rest = 0.45 + 0.55 * sin(3.14159265 * (bar + 0.5) / setup.x);
        tall = mix(rest, 0.3 + 0.7 * swing, voice.y);
    }

    let cap = 0.5 * setup.y;
    let off = vec2<f32>(local.x - bar * pitch - cap, local.y - 0.5 * size.y);
    let reach = max(0.5 * size.y * tall - cap, 0.0);
    let past = length(vec2<f32>(off.x, max(abs(off.y) - reach, 0.0))) - cap;
    let solid = shader.params[1].a * strong * clamp(0.5 - past * scale, 0.0, 1.0);
    if (solid <= 0.002) {
        discard;
    }
    let ink = shader.params[1].rgb;
    if (globals.premultiplied_alpha != 0u) {
        return vec4<f32>(ink * solid, solid);
    }
    return vec4<f32>(ink, solid);
}
