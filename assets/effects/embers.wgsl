// Embers: sparks in the theme's accent color rise through the sidebar.
// @on sidebar

fn sparks(p: vec2f, cell_size: f32, speed: f32, seed: f32) -> f32 {
    let q = vec2f(p.x, p.y + fx.time * speed) / cell_size;
    let cell = floor(q);
    let chance = hash21(cell + seed);
    let sway = 0.5 + 0.3 * sin(fx.time * (0.6 + chance) + chance * 40.0);
    let d = length(fract(q) - vec2f(sway, 0.5)) * cell_size;
    let glow = 0.65 + 0.35 * sin(fx.time * 3.0 + chance * 90.0);
    return (ink(d - 1.0) + 0.35 * exp(-d * d / 14.0)) * step(0.78, chance) * glow;
}

fn effect(p: vec2f) -> vec4f {
    let height = (p.y - fx.host.min.y) / max(fx.host.max.y - fx.host.min.y, 1.0);
    let light = sparks(p, 46.0, 22.0, 1.3) + sparks(p, 71.0, 34.0, 7.9);
    return vec4f(fx.accent.rgb, light * smoothstep(0.1, 1.0, height) * 0.7);
}
