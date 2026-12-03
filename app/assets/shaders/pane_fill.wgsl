// A pane's surface fill behind its backdrop, rounded to the pane's inner corner radius.
//
// params: device pixels per point, the pane's corner radius in points, unused, unused;
// then the surface's colour (r, g, b, a).

@fragment
fn fs_main(input: Varying) -> @location(0) vec4<f32> {
    let shader = instances[input.instance];
    let device = input.position.xy;
    if (any(device < shader.clip.xy) || any(device >= shader.clip.xy + shader.clip.zw)) {
        discard;
    }
    let setup = shader.params[0];
    let scale = max(setup.x, 1.0);
    let radius = max(setup.y, 0.0);
    let size = shader.bounds.zw / scale;
    let local = (device - shader.bounds.xy) / scale;
    let corner = abs(local - 0.5 * size) - (0.5 * size - radius);
    let dist = length(max(corner, vec2<f32>(0.0))) + min(max(corner.x, corner.y), 0.0) - radius;
    let edge = 0.5 / scale;
    let coverage = 1.0 - smoothstep(-edge, edge, dist);
    if (coverage <= 0.0) {
        discard;
    }
    let colour = shader.params[1];
    let alpha = colour.a * coverage;
    if (globals.premultiplied_alpha != 0u) {
        return vec4<f32>(colour.rgb * alpha, alpha);
    }
    return vec4<f32>(colour.rgb, alpha);
}
