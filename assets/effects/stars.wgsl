// Stars: a slow, twinkling sky behind the whole app, nearer stars drifting faster.
// @on background

fn layer(p: vec2f, cell_size: f32, speed: f32, size: f32, seed: f32) -> f32 {
    let q = (p + vec2f(fx.time * speed, fx.time * speed * 0.18)) / cell_size;
    let cell = floor(q);
    let chance = hash21(cell + seed);
    let at = 0.2 + 0.6 * vec2f(hash21(cell + seed + 3.1), hash21(cell + seed + 7.7));
    let d = length(fract(q) - at) * cell_size;
    let twinkle = 0.65 + 0.35 * sin(fx.time * (0.5 + 1.5 * chance) + chance * 90.0);
    let glow = 0.3 * exp(-d * d / (9.0 * size * size));
    return (ink(d - size * (0.5 + 0.5 * chance)) + glow) * step(0.45, chance) * twinkle;
}

fn effect(p: vec2f) -> vec4f {
    let far = 0.55 * layer(p, 38.0, 1.5, 0.7, 1.3);
    let middle = 0.8 * layer(p, 71.0, 3.5, 1.0, 5.9);
    let near = layer(p, 137.0, 7.0, 1.5, 9.2);
    // The nearest ones take a little of the theme's accent.
    let color = mix(fx.text.rgb, fx.accent.rgb, 0.35 * step(0.01, near));
    return vec4f(color, far + middle + near);
}
