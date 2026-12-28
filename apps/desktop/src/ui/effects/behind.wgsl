// Copies the part of the background an effect drew that falls on one region of the app.

struct Part {
    /// The region, in window points.
    min: vec2f,
    max: vec2f,
    /// The size in points of what the picture spans.
    span: vec2f,
    radius: f32,
    pixels_per_point: f32,
    fade: f32,
}

@group(0) @binding(0) var<uniform> part: Part;
@group(0) @binding(1) var picture: texture_2d<f32>;
@group(0) @binding(2) var smooth_sampler: sampler;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let p = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(p * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let p = position.xy / part.pixels_per_point;
    var ink = part.fade;
    // Square parts are cut off exactly where they end, so they join up with no seam.
    if (part.radius > 0.0) {
        let half = (part.max - part.min) * 0.5;
        let q = abs(p - part.min - half) - half + part.radius;
        let d = length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0) - part.radius;
        ink *= clamp(0.5 - d * part.pixels_per_point, 0.0, 1.0);
    }
    return textureSampleLevel(picture, smooth_sampler, p / part.span, 0.0) * ink;
}
