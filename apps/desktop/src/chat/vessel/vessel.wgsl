//! The photorealistic crystal vessel: a faceted glass tube with segmented green and red liquid,
//! caustics, bubbles and a rushing fill head; the rest of the tube holds clear liquid.

struct Uniforms {
    rect_min: vec2f,
    size: vec2f,
    pixels_per_point: f32,
    time: f32,
    level: f32,
    hover: f32,
    green_end: f32,
    is_light: f32,
    has_liquid: f32,
    opacity: f32,
    flow_mode: f32,
    rush: f32,
    is_srgb: f32,
    _pad: f32,
    color_from: vec4f,
    color_to: vec4f,
}

@group(0) @binding(0) var<uniform> u: Uniforms;

const TAU: f32 = 6.28318530718;
/// Widest soft edge between green and red, and how far seam eddies push it.
const SEAM_FEATHER: f32 = 9.0;
const SEAM_REACH: f32 = 60.0;
/// Bubbles repeat over this length, so their speed and spacing do not depend on the width.
const BUBBLE_SPAN: f32 = 480.0;
/// How far resting liquid sways to each side, and how far its edges follow.
const SWAY_REACH: f32 = 8.0;
const EDGE_SWAY: f32 = 1.5;
/// The clear liquid: its glint, how little light it absorbs, and how much of it hides the glass.
const CLEAR_TINT: vec3f = vec3f(0.80, 0.88, 0.95);
const CLEAR_ABSORB: vec3f = vec3f(0.16, 0.14, 0.11);
const CLEAR_OPACITY: f32 = 0.34;
/// Boiling bubbles repeat over a shorter length, so even a narrow segment simmers.
const BOIL_SPAN: f32 = 240.0;

fn hash21(p: vec2f) -> f32 {
    let q = fract(p * vec2f(123.34, 456.21));
    let d = dot(q, q + 45.32);
    return fract(d * (q.x + q.y));
}

/// What a liquid of colour `c` absorbs: little of its strongest channel, most of the others.
fn absorption(c: vec3f) -> vec3f {
    let peak = max(max(c.r, c.g), max(c.b, 0.001));
    return vec3f(0.22) + 3.7 * pow(max(vec3f(1.0) - c / peak, vec3f(0.0)), vec3f(1.6));
}

/// 1 up to `low`, 0 from `high` on; `smoothstep` with reversed edges is undefined.
fn fade(low: f32, high: f32, x: f32) -> f32 {
    return 1.0 - smoothstep(low, high, x);
}

/// How far the standing seam eddies push the border between green and red at `p`, from -1 to 1.
fn eddies(p: vec2f, wt: f32) -> f32 {
    let q = p + vec2f(
        5.0 * sin(p.y * 0.62),
        2.2 * sin(p.x * 0.085),
    );
    return 0.52 * sin(q.y * 0.58 + q.x * 0.050) * cos(wt * 300.0)
        + 0.30 * sin(q.y * 0.95 - q.x * 0.105) * cos(wt * 410.0 + 0.7)
        + 0.18 * sin(q.y * 0.45 + q.x * 0.230) * cos(wt * 530.0 + 1.1);
}

fn gamma_to_linear(c: vec3f) -> vec3f {
    let lo = c / 12.92;
    let hi = pow((c + vec3f(0.055)) / 1.055, vec3f(2.4));
    return select(hi, lo, c <= vec3f(0.04045));
}

/// Flowing caustics: scrolling ridges, used by the moving flow layer.
fn caustic_pattern(uv: vec2f, wt: f32) -> f32 {
    var p = uv * vec2f(0.055, 0.14);
    var acc = 0.0;
    for (var i = 0; i < 3; i = i + 1) {
        let fi = f32(i);
        let a = p.x * (1.3 + fi * 0.6) - wt * (1490.0 + fi * 515.0)
            + sin(p.y * 2.4 + wt * 974.0 + fi);
        let b = p.y * (2.1 + fi * 0.5) + cos(p.x * 1.1 - wt * 1203.0 - fi * 1.3);
        let ridge = 1.0 - abs(sin(a) * cos(b));
        acc = acc + pow(clamp(ridge, 0.0, 1.0), 5.0);
    }
    return acc * 0.38;
}

/// Boiling caustics: bounded in-place wobble, never a linear scroll.
fn boil_caustic_pattern(uv: vec2f, wt: f32) -> f32 {
    var p = uv * vec2f(0.055, 0.14);
    var acc = 0.0;
    for (var i = 0; i < 3; i = i + 1) {
        let fi = f32(i);
        let a = p.x * (1.3 + fi * 0.6)
            + 1.0 * sin(wt * (1490.0 + fi * 515.0))
            + sin(p.y * 2.4 + 0.9 * sin(wt * (974.0 + fi * 61.0)) + fi);
        let b = p.y * (2.1 + fi * 0.5)
            + cos(p.x * 1.1 - 0.9 * sin(wt * (1203.0 + fi * 47.0)) - fi * 1.3);
        let ridge = 1.0 - abs(sin(a) * cos(b));
        acc = acc + pow(clamp(ridge, 0.0, 1.0), 5.0);
    }
    return acc * 0.38;
}

fn studio_env(r: vec3f) -> vec3f {
    let softbox = smoothstep(0.55, 0.92, -r.y) * smoothstep(-0.3, 0.6, r.z);
    let rim_light = smoothstep(0.45, 0.95, r.y) * 0.35;
    let horizon = exp(-abs(r.y) * 5.0) * 0.14;
    return vec3f(0.04, 0.05, 0.07)
        + vec3f(0.95, 0.98, 1.0) * softbox * 1.15
        + vec3f(0.35, 0.50, 0.65) * rim_light
        + vec3f(0.18, 0.24, 0.30) * horizon;
}

@vertex
fn vs_main(@builtin(vertex_index) vertex: u32) -> @builtin(position) vec4f {
    var positions = array<vec2f, 3>(
        vec2f(-1.0, -1.0),
        vec2f(3.0, -1.0),
        vec2f(-1.0, 3.0),
    );
    return vec4f(positions[vertex], 0.0, 1.0);
}

@fragment
fn fs_main(@builtin(position) frag: vec4f) -> @location(0) vec4f {
    let logical = frag.xy / max(u.pixels_per_point, 0.001);
    let local = logical - u.rect_min;
    let p = local - u.size * 0.5;

    let size = max(u.size, vec2f(1.0, 1.0));
    let hw = max(size.x * 0.5 - 1.0, 1.0);
    let hh = max(min(10.0, size.y * 0.5 - 2.0), 1.0);
    let tip = min(min(14.0, hh * 1.4), hw * 0.6);
    let body = max(hw - tip, 1.0);
    let dx = max(abs(p.x) - body, 0.0);
    let h = hh * clamp(1.0 - dx / tip, 0.0, 1.0);
    let d_outer = abs(p.y) - h;
    let x_mask = fade(hw - 0.6, hw + 0.8, abs(p.x));
    let mask = fade(-0.5, 0.8, d_outer) * x_mask;

    let wt = u.time * (TAU / 3600.0);
    let spin = u.time / 3600.0;
    let level = clamp(u.level, 0.0, 1.0);

    // At rest the liquid sways gently from side to side; the sum of whole-cycle sines never drifts.
    let m = smoothstep(0.0, 1.0, abs(u.flow_mode));
    let sway = (1.0 - m) * (0.85 * sin(wt * 900.0) + 0.15 * sin(wt * 1430.0 + 1.1));
    let sx = p.x - SWAY_REACH * sway;

    // Green fills [0, green_end], red fills [green_end, level], the rest stays empty.
    let green_frac = clamp(u.green_end, 0.0, level);
    let red_frac = max(level - green_frac, 0.0);
    let narrow_px = min(green_frac, red_frac) * (2.0 * hw);
    let seam_feather = min(SEAM_FEATHER, narrow_px * 0.22);
    let seam_reach = min(SEAM_REACH, min(hw * 0.3, narrow_px * 0.25));
    let eddy_x = seam_reach * eddies(p, wt);
    let seam_base = mix(-hw, hw, green_frac) + min(EDGE_SWAY, narrow_px * 0.15) * sway;
    let green_present = smoothstep(0.0, 0.02, green_frac);
    let red_present = smoothstep(0.0, 0.02, red_frac);
    let seam_right = hw + seam_feather + seam_reach + 2.0;
    let seam_left = -hw - seam_feather - seam_reach - 2.0;
    let seam_both = mix(seam_base, seam_right, 1.0 - red_present);
    let seam_x = mix(seam_left, seam_both, green_present);
    let seam_width = max(seam_feather, 0.001);
    var mix_s = clamp((p.x + eddy_x - seam_x) / (2.0 * seam_width) + 0.5, 0.0, 1.0);
    mix_s = mix_s * mix_s * (3.0 - 2.0 * mix_s);
    let tint_from = u.color_from.rgb;
    let tint_to = u.color_to.rgb;

    let dark_bg = vec3f(0.065, 0.072, 0.088);
    let light_bg = vec3f(0.86, 0.88, 0.91);
    let bg = mix(dark_bg, light_bg, u.is_light);

    // The colored edge barely follows, less when the color or the clear liquid beside it is narrow.
    let edge_room = min(level, 1.0 - level) * (2.0 * hw);
    let edge_sway = min(EDGE_SWAY, edge_room * 0.15) * sway;
    let front_x = mix(-hw, hw, level) + edge_sway;
    let front_edge = mix(-hw - 6.0, hw + 6.0, level) + edge_sway;
    // The colors meet the clear liquid along the same eddying seam they meet each other.
    let rest_feather = max(min(SEAM_FEATHER, edge_room * 0.22), 0.001);
    let rest_reach = min(SEAM_REACH, min(hw * 0.3, edge_room * 0.25));
    let rest_x = p.x + rest_reach * eddies(p + vec2f(37.0, 3.0), wt);
    var rest = clamp((rest_x - front_x) / (2.0 * rest_feather) + 0.5, 0.0, 1.0);
    rest = rest * rest * (3.0 - 2.0 * rest);
    if (level <= 0.001) {
        rest = 1.0;
    } else if (level >= 0.999) {
        rest = 0.0;
    }
    let color_glow = mix(tint_from, tint_to, mix_s);
    let tint_glow = mix(color_glow, CLEAR_TINT, rest);
    let has_liquid = clamp(u.has_liquid, 0.0, 1.0);
    let under_liq = fade(front_edge - 14.0, front_edge + 14.0, p.x) * has_liquid;
    let drop_d = max(p.y - h, 0.0);
    let shadow_strength = mix(0.38, 0.18, u.is_light);
    let shadow = exp(-drop_d * 0.28) * shadow_strength * step(0.0, p.y) * x_mask;
    let under_glow = exp(-drop_d * 0.22) * 0.16 * under_liq * step(0.0, p.y) * x_mask;

    // Boil and flow are computed at constant speeds and crossfaded, never slowed by `flow_mode`.
    let dir = select(-1.0, 1.0, u.flow_mode >= 0.0);
    let fx = dir * p.x;

    var col = vec3f(0.0);
    if (mask > 0.001) {
        let ny = clamp(p.y / max(h, 0.001), -1.0, 1.0);
        let nz = sqrt(max(1.0 - ny * ny, 0.001));
        let tip_nx = select(0.0, sign(p.x) * 0.48, dx > 0.0);
        let N = normalize(vec3f(tip_nx, ny, nz));
        let V = vec3f(0.0, 0.0, 1.0);
        let R = reflect(-V, N);
        let ndotv = clamp(dot(N, V), 0.0, 1.0);

        let refr = refract(-V, N, 1.0 / 1.52);
        let wall_t = 0.16;
        let inner_h = h * (1.0 - wall_t);
        let refr_y = p.y + refr.y * (h * wall_t * 2.2);
        let in_ny = refr_y / max(inner_h, 0.001);
        let inside_cavity = fade(0.88, 1.04, abs(in_ny));

        let lively = 0.6 + 0.4 * clamp(u.hover, 0.0, 1.0);

        let liq = inside_cavity;

        let chord = sqrt(max(1.0 - clamp(in_ny * in_ny, 0.0, 1.0), 0.0)) * 2.0;
        let depth_t = clamp(0.5 + 0.5 * in_ny, 0.0, 1.0);
        let depth = 0.45 + chord * 0.75 + depth_t * 0.65;
        // Mixing the light that comes through, not the absorption, keeps the seam from going black.
        let seam = 4.0 * mix_s * (1.0 - mix_s);
        let colored = mix(
            exp(-absorption(tint_from) * depth),
            exp(-absorption(tint_to) * depth),
            mix_s,
        ) * (1.0 + 0.45 * seam);
        let clear = exp(-CLEAR_ABSORB * depth) * (1.0 + 1.8 * rest * (1.0 - rest));
        let transmit = mix(colored, clear, rest);
        let back_light = vec3f(0.32, 0.36, 0.42) + tint_glow * 0.55;
        var fluid = back_light * transmit * 1.45;
        let caust_flow = caustic_pattern(vec2f(fx, refr_y), wt);
        let caust_boil = boil_caustic_pattern(vec2f(sx, refr_y), wt);
        let caust = mix(caust_boil, caust_flow, m) * smoothstep(0.25, 0.92, in_ny);
        fluid = fluid + (tint_glow * 0.85 + vec3f(0.25)) * caust * (0.55 + 0.45 * lively);

        let L = normalize(vec3f(-0.22, -0.78, 0.58));

        var bubble_dark = 1.0;
        var bubble_light = vec3f(0.0);
        if (m > 0.001) {
            let w = m;
            for (var i = 0; i < 16; i = i + 1) {
                let fi = f32(i);
                let layer = select(0.55, 1.0, i < 7);
                let laps = floor((560.0 + hash21(vec2f(fi, 1.3)) * 710.0) * layer);
                let lap = hash21(vec2f(fi, 4.7)) + fract(spin * laps);
                let bubble_x = (fract((fx + hw) / BUBBLE_SPAN - lap + 0.5) - 0.5) * BUBBLE_SPAN;
                let by = (hash21(vec2f(fi, 8.9)) * 1.35 - 0.52) * inner_h;
                let r = (0.95 + hash21(vec2f(fi, 13.1)) * 1.45) * layer;
                let bp = vec2f(bubble_x * dir, refr_y - by) / vec2f(r * 1.25, r);
                let bd = length(bp);
                if (bd < 1.0 && liq > 0.05) {
                    let b_nz = sqrt(max(1.0 - bd * bd, 0.0));
                    let bN = normalize(vec3f(bp.x, bp.y, b_nz));
                    let tir = pow(1.0 - b_nz, 2.2);
                    let b_spec = pow(max(dot(bN, normalize(L + V)), 0.0), 22.0);
                    let b_rim = smoothstep(0.55, 0.96, bd) * fade(0.90, 1.0, bd);
                    let b_crescent = smoothstep(0.1, 0.85, bp.y) * b_rim * 0.75;
                    bubble_dark = bubble_dark * (1.0 - tir * 0.55 * liq * w);
                    bubble_light = bubble_light
                        + (vec3f(0.88, 0.98, 1.0) * (b_spec * 1.15 + b_crescent * 0.55))
                            * liq * layer * (0.7 + 0.3 * lively) * w;
                }
            }
        }
        if (1.0 - m > 0.001) {
            let w = 1.0 - m;
            for (var i = 0; i < 16; i = i + 1) {
                let fi = f32(i);
                let layer = select(0.55, 1.0, i < 7);
                let laps = 1200.0 + floor(hash21(vec2f(fi, 21.7)) * 700.0);
                let rise = fract(hash21(vec2f(fi, 4.7)) + fract(spin * laps));
                let bx = (fract(fi * 0.4375) + hash21(vec2f(fi, 3.7)) / 16.0) * BOIL_SPAN;
                let bubble_x = (fract((sx - bx) / BOIL_SPAN + 0.5) - 0.5) * BOIL_SPAN;
                let wobble_w = 500.0 + floor(hash21(vec2f(fi, 5.9)) * 200.0);
                let wobble_x = 1.5 * sin(wt * wobble_w + fi * 1.7);
                let bubble_y = mix(inner_h, -inner_h, rise);
                let growth = 0.9 + 0.5 * rise;
                let r = (0.95 + hash21(vec2f(fi, 13.1)) * 1.45) * layer * growth;
                let bp = vec2f(bubble_x + wobble_x, refr_y - bubble_y) / vec2f(r * 1.25, r);
                let bd = length(bp);
                let life = smoothstep(0.0, 0.15, rise) * (1.0 - smoothstep(0.85, 1.0, rise));
                if (bd < 1.0 && liq > 0.05 && life > 0.01) {
                    let weight = w * life;
                    let b_nz = sqrt(max(1.0 - bd * bd, 0.0));
                    let bN = normalize(vec3f(bp.x, bp.y, b_nz));
                    let tir = pow(1.0 - b_nz, 2.2);
                    let b_spec = pow(max(dot(bN, normalize(L + V)), 0.0), 22.0);
                    let b_rim = smoothstep(0.55, 0.96, bd) * fade(0.90, 1.0, bd);
                    let b_crescent = smoothstep(0.1, 0.85, bp.y) * b_rim * 0.75;
                    bubble_dark = bubble_dark * (1.0 - tir * 0.55 * liq * weight);
                    bubble_light = bubble_light
                        + (vec3f(0.88, 0.98, 1.0) * (b_spec * 1.15 + b_crescent * 0.55))
                            * liq * layer * (0.7 + 0.3 * lively) * weight;
                }
            }
        }
        fluid = fluid * bubble_dark;

        // Clear liquid lets the glass through; its bubbles keep their full light.
        let glass = (bg * 0.65 + studio_env(refr) * 0.22) * mix(1.0, bubble_dark, rest * liq);
        col = mix(glass, fluid, liq * mix(1.0, CLEAR_OPACITY, rest))
            + bubble_light * (1.0 + 0.6 * rest) * liq;

        let wall_ring = exp(-pow((abs(ny) - (1.0 - wall_t)) * 14.0, 2.0));
        col = col * (1.0 - wall_ring * 0.30)
            + mix(vec3f(0.45, 0.52, 0.60), tint_glow + 0.35, liq) * wall_ring * 0.16;

        let fresnel = 0.04 + 0.96 * pow(1.0 - ndotv, 4.2);
        let env_refl = studio_env(R);
        let top_streak = exp(-pow((ny + 0.58) * 11.0, 2.0)) * 0.68;
        let sharp_edge = pow(abs(ny), 7.0) * 0.55;
        col = mix(col, env_refl, clamp(fresnel * 0.82, 0.0, 0.88));
        col = col + vec3f(0.96, 0.99, 1.0) * top_streak
            + mix(vec3f(0.65, 0.75, 0.85), tint_glow + 0.45, liq) * sharp_edge;

        let inside_h = hh * (1.0 - wall_t);
        if (has_liquid > 0.5) {
            if (u.rush > 0.001) {
                let rush = clamp(u.rush, 0.0, 1.0);
                let head_x = p.x - front_x;
                let head_y = p.y / max(inside_h, 0.001);
                let head_r = length(vec2f(head_x / max(inside_h * 1.1, 0.001), head_y));
                let head_core = fade(0.25, 1.0, head_r);
                let head_trail = exp(-max(head_x, 0.0) * 0.35 + min(head_x, 0.0) * 0.035)
                    * exp(-head_y * head_y * 1.8);
                let glow_col = color_glow * 0.85 + vec3f(0.45);
                col = col + glow_col * (head_core * 0.7 + head_trail * 0.35) * rush;
                for (var i = 0; i < 3; i = i + 1) {
                    let fi = f32(i);
                    let ahead = fract(spin * 7200.0 + fi * 0.31 + hash21(vec2f(fi, 2.1)));
                    let drop_x = clamp(
                        front_x + 3.0 + ahead * min(18.0, tip * 2.2),
                        -hw + 0.5,
                        hw - 0.5,
                    );
                    let drop_y = sin(wt * 2100.0 + fi * 2.1) * max(inside_h * 0.34, 0.4);
                    let drop_d2 = length(vec2f(p.x - drop_x, p.y - drop_y))
                        / max(0.9 - fi * 0.15, 0.3);
                    let drop = fade(0.0, 1.0, drop_d2) * (1.0 - ahead) * rush;
                    col = col + (color_glow * 0.8 + vec3f(0.5)) * drop * 0.8;
                }
            }
        }
    }

    let out_a = clamp(shadow + under_glow, 0.0, 1.0);
    let out_rgb = tint_glow * under_glow * (1.0 - shadow * 0.5);
    var premul = col * mask + out_rgb * (1.0 - mask);
    var alpha = mask + out_a * (1.0 - mask);
    let opacity = clamp(u.opacity, 0.0, 1.0);
    alpha = clamp(alpha * opacity, 0.0, 1.0);
    premul = premul * opacity;
    if (u.is_srgb > 0.5 && alpha > 0.0001) {
        let gamma = premul / alpha;
        premul = gamma_to_linear(gamma) * alpha;
    }
    return vec4f(premul, alpha);
}
