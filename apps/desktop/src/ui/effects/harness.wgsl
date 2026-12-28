
// ----- what every theme effect can use; the effect's own code comes before this -----

const MAX_SURFACES: i32 = 32;
const SIDEBAR: f32 = 1.0;
const PROJECT: f32 = 2.0;
const WINDOW: f32 = 3.0;
const TAB: f32 = 4.0;
const MESSAGE_BOX: f32 = 5.0;
const MESSAGE: f32 = 6.0;
const SESSION: f32 = 7.0;
const STATUS_BAR: f32 = 8.0;
const BACKGROUND: f32 = 9.0;
const QUOTA: f32 = 10.0;
/// How opaque an effect may be behind a message, so its text stays readable.
const BEHIND_MESSAGE: f32 = 0.45;
/// The same behind the whole app, where any text may be.
const BEHIND_APP: f32 = 0.85;

/// A part of the UI, in window points. `kind` is 0 when there is none.
struct Surface {
    min: vec2f,
    max: vec2f,
    kind: f32,
    is_active: f32,
    radius: f32,
    _fx_pad: f32,
}

/// How busy the computer is, each from 0 to 1, or -1 when it does not tell.
struct Load {
    cpu: f32,
    memory: f32,
    gpu: f32,
    gpu_memory: f32,
}

/// A provider of models, such as Claude.
struct Provider {
    /// From 0 to 1 as it appears, while it has an open session, and back when it has none.
    shown: f32,
    /// 1 while one of its sessions works, 0 at rest.
    busy: f32,
    /// How much of its 5-hour quota is used, from 0 to 1, or -1 when it reports none.
    quota: f32,
    /// Seconds spent busy: a clock that stands still at rest.
    flow: f32,
}

struct _FxUniforms {
    /// Seconds since this run of the effect began (`@every`), or since the app started.
    time: f32,
    /// How many runs came before this one.
    cycle: f32,
    pixels_per_point: f32,
    is_srgb: f32,
    /// The surface being drawn on.
    host: Surface,
    accent: vec4f,
    danger: vec4f,
    text: vec4f,
    background: vec4f,
    /// How many surfaces there are, then cores.
    count: vec4f,
    surfaces: array<Surface, 32>,
    load: Load,
    /// Clocks that run as fast as each load is high.
    flow: Load,
    _fx_cores: array<vec4f, 16>,
    providers: array<Provider, 6>,
}

@group(0) @binding(0) var<uniform> fx: _FxUniforms;
@group(0) @binding(1) var _fx_smooth: sampler;
@group(0) @binding(2) var _fx_logos: texture_2d<f32>;
/// Pictures made beforehand, for a shipped scene.
@group(0) @binding(3) var _fx_board: texture_2d<f32>;
@group(0) @binding(4) var _fx_light: texture_2d<f32>;

/// How many cores the processor has, 0 while that is not known.
fn core_count() -> i32 {
    return i32(fx.count.y);
}

/// The load of the core `i`, from 0 to 1, or -1 when there is no such core.
fn core_load(i: i32) -> f32 {
    let at = clamp(i, 0, 63);
    return select(-1.0, fx._fx_cores[at / 4][at % 4], i == at);
}

/// The load of the band `i` when all cores are shared out over `bands` of them, 4 to 64: from 0 to
/// 1, or -1 while it is not known. With fewer cores than bands, some show the same core.
fn core_band(i: i32, bands: i32) -> f32 {
    let count = core_count();
    if (count <= 0) {
        return -1.0;
    }
    let all = clamp(bands, 4, 64);
    let at = clamp(i, 0, all - 1);
    let first = at * count / all;
    let last = max((at + 1) * count / all, first + 1);
    var sum = 0.0;
    for (var k = first; k < last; k++) {
        sum += core_load(k);
    }
    return sum / f32(last - first);
}

/// The color of something that fills up, `usage` from 0 to 1: green, yellow from about 0.7 and red
/// from about 0.9.
fn usage_color(usage: f32) -> vec3f {
    let warm = mix(vec3f(0.46, 0.89, 0.08), vec3f(0.98, 0.79, 0.10), smoothstep(0.55, 0.75, usage));
    return mix(warm, vec3f(0.98, 0.25, 0.14), smoothstep(0.78, 0.92, usage));
}

/// Where the provider `i` stands among those shown: its place, counted from 0, and how many there
/// are. Both glide as one appears or goes, so a row of them closes up smoothly.
fn provider_place(i: i32) -> vec2f {
    var place = vec2f(0.0);
    for (var k = 0; k < 6; k++) {
        let shown = fx.providers[k].shown;
        place += vec2f(select(0.0, shown, k < i), shown);
    }
    return place;
}

/// The logo of the provider `i` at `at`, which goes from 0 to 1 over its square.
fn provider_logo(i: i32, at: vec2f) -> vec4f {
    let x = (f32(clamp(i, 0, 5)) + clamp(at.x, 0.0, 1.0)) / 6.0;
    let logo = textureSampleLevel(_fx_logos, _fx_smooth, vec2f(x, clamp(at.y, 0.0, 1.0)), 0.0);
    return logo * step(0.0, min(at.x, at.y)) * step(max(at.x, at.y), 1.0);
}

/// The first surface of `kind` (only the active one when `only_active`).
fn find_surface(kind: f32, only_active: bool) -> Surface {
    let count = min(i32(fx.count.x), MAX_SURFACES);
    for (var i = 0; i < count; i++) {
        let s = fx.surfaces[i];
        if (s.kind == kind && (s.is_active > 0.5 || !only_active)) {
            return s;
        }
    }
    return Surface();
}

/// The surface of `kind` that `p` is on.
fn surface_at(kind: f32, p: vec2f) -> Surface {
    let count = min(i32(fx.count.x), MAX_SURFACES);
    for (var i = 0; i < count; i++) {
        let s = fx.surfaces[i];
        if (s.kind == kind && all(p >= s.min) && all(p <= s.max)) {
            return s;
        }
    }
    return Surface();
}

/// Where a drawing is on the host, whatever the size of the window.
struct Fit {
    /// The pixel, from the middle of the drawing, where 1 is the drawing's radius.
    p: vec2f,
    /// That radius, in points.
    size: f32,
    /// How far the host goes to the left and top of the middle, and to the right and bottom, in
    /// the same measure as `p`.
    before: vec2f,
    after: vec2f,
}

/// Fits a drawing on the host: its radius is `size` of the host's shorter side, and its middle is
/// at the point `at`, `lean` radii further, but never so close to a border that it is cut off.
fn fit(p: vec2f, at: vec2f, lean: vec2f, size: f32) -> Fit {
    let host = fx.host.max - fx.host.min;
    // A window wider than high has room to spare on its sides.
    let r = max(size * min(host.y, host.x * 0.75), 1.0);
    let room = min(vec2f(1.15 * r), host * 0.5);
    let middle = clamp(at + lean * r, fx.host.min + room, fx.host.max - room);
    return Fit((p - middle) / r, r, (middle - fx.host.min) / r, (fx.host.max - middle) / r);
}

/// Stretches what leaves a fitted drawing to reach the border: `x` is how far the pixel is from
/// the middle, `reach` how far the border is and `drawn` how long you draw it. Gives the `x` to
/// draw at; the drawing itself, up to 1, stays as it is.
fn stretch(x: f32, reach: f32, drawn: f32) -> f32 {
    let times = max((reach - 1.0) / max(drawn - 1.0, 0.01), 0.1);
    return select(x, 1.0 + (x - 1.0) / times, x > 1.0);
}

/// A steady random number from 0 to 1 for `p`.
fn hash21(p: vec2f) -> f32 {
    let q = fract(p * vec2f(123.34, 456.21));
    let d = dot(q, q + 45.32);
    return fract(d * (q.x + q.y));
}

/// Smooth noise from 0 to 1.
fn noise(p: vec2f) -> f32 {
    let cell = floor(p);
    let f = fract(p);
    let k = f * f * (3.0 - 2.0 * f);
    return mix(
        mix(hash21(cell), hash21(cell + vec2f(1.0, 0.0)), k.x),
        mix(hash21(cell + vec2f(0.0, 1.0)), hash21(cell + vec2f(1.0, 1.0)), k.x),
        k.y,
    );
}

/// Cells of about 1 across: 0 on the walls between them, more towards their middles.
fn cells(p: vec2f) -> f32 {
    let home = floor(p);
    let at = p - home;
    var near = vec2f(8.0);
    for (var i = 0; i < 9; i++) {
        let cell = vec2f(f32(i % 3) - 1.0, f32(i / 3) - 1.0);
        let h = hash21(home + cell);
        let to = cell + vec2f(h, fract(h * 57.31)) - at;
        let d = dot(to, to);
        near = select(vec2f(near.x, min(near.y, d)), vec2f(d, near.x), d < near.x);
    }
    return sqrt(near.y) - sqrt(near.x);
}

/// Layered noise from 0 to 1, for smoke, fog and liquid.
fn fbm(p: vec2f) -> f32 {
    return (noise(p) * 8.0 + noise(p * 2.03) * 4.0 + noise(p * 4.09) * 2.0 + noise(p * 8.17)) / 15.0;
}

/// Coverage of a shape from its signed distance, with a smooth edge.
fn ink(distance: f32) -> f32 {
    return 1.0 - smoothstep(-0.6, 0.6, distance);
}

/// Distance from `p` to the edge of `s`, negative inside.
fn surface_distance(p: vec2f, s: Surface) -> f32 {
    let q = abs(p - (s.min + s.max) * 0.5) - (s.max - s.min) * 0.5 + vec2f(s.radius);
    return length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0) - s.radius;
}

/// Distance to a drop at `at`; `stretch` above 1 draws its tail out upwards.
fn drop_distance(p: vec2f, at: vec2f, radius: f32, stretch: f32) -> f32 {
    let q = p - at;
    let up = max(-q.y, 0.0);
    let tail = max(radius * stretch * 2.0, 0.001);
    let width = radius * max(1.0 - up / tail, 0.0);
    return select(length(q) - radius, max(abs(q.x) - width, up - tail), q.y < 0.0);
}

/// Coverage of droplets thrown up from `at`, `t` seconds after an impact.
fn splash(p: vec2f, at: vec2f, t: f32, size: f32, seed: f32) -> f32 {
    var cover = 0.0;
    if (t < 0.0 || length(p - at) > 160.0 * size) {
        return cover;
    }
    for (var i = 0; i < 9; i++) {
        let n = f32(i);
        let a = hash21(vec2f(n + 1.3, seed + 5.1));
        let b = hash21(vec2f(n + 8.9, seed + 2.7));
        let c = at + size * vec2f(
            (n - 4.0) * (20.0 + 26.0 * a) * t,
            -(70.0 + 95.0 * b) * t + 210.0 * t * t,
        );
        let radius = size * (1.1 + 1.5 * a) * exp(-t * 0.9);
        cover = max(cover, ink(length(p - c) - radius) * step(c.y, at.y + 1.0));
    }
    return cover;
}

/// Coverage of a drop's impact on the top border of `s` at `x`, `t` seconds after it: droplets, the
/// crown it pushes up, and a wet line that runs along the border both ways.
fn impact(p: vec2f, s: Surface, x: f32, t: f32, size: f32, seed: f32) -> f32 {
    if (t < 0.0) {
        return 0.0;
    }
    let top = s.min.y;
    let droplets = splash(p, vec2f(x, top), t, size, seed);
    let dx = abs(p.x - x) / size;
    // A spiky ring that opens and sinks back.
    let spikes = 0.55 + 0.45 * cos(dx * 1.3);
    let off = (dx - 3.5 - 56.0 * t) / (3.0 + 9.4 * t);
    let rise = 15.0 * size * smoothstep(0.0, 0.07, t) * exp(-t * 6.5) * spikes * exp(-off * off);
    let crown = ink(top - p.y - rise) * step(0.6, rise) * step(p.y, top + 1.0);
    let inside = step(s.min.x + s.radius, p.x) * step(p.x, s.max.x - s.radius);
    let wave = (0.5 + 0.5 * cos(dx * 0.27 - t * 16.0)) * 2.4 * size * exp(-dx * 0.05 - t * 3.2);
    let wet = ink(abs(p.y - top + wave * 0.5) - 0.8 - wave * 0.5)
        * (1.0 - smoothstep(0.5, 1.0, dx / (24.0 + 112.0 * t)))
        * inside * exp(-t * 2.2);
    return max(max(droplets, crown), wet);
}

/// Coverage of liquid that clings under the bottom border of `s` and gathers at `x`, `full` (0 to
/// 1) of what can hang there: first a film, then a bulge that sags until a drop would let go.
fn hang(p: vec2f, s: Surface, x: f32, full: f32, size: f32) -> f32 {
    let below = p.y - s.max.y;
    if (full <= 0.0 || below < -1.0 || below > 16.0 * size) {
        return 0.0;
    }
    let dx = (p.x - x) / size;
    // The film draws together as the drop takes it in.
    let ends = smoothstep(s.min.x + s.radius * 0.5, s.min.x + s.radius * 2.0, p.x)
        * (1.0 - smoothstep(s.max.x - s.radius * 2.0, s.max.x - s.radius * 0.5, p.x));
    let film = 3.6 * sqrt(full) * exp(-dx * dx / mix(2600.0, 900.0, full)) * ends;
    let heavy = smoothstep(0.2, 1.0, full);
    let round = length(vec2f(dx, below / size - 6.5 * heavy)) - 4.8 * heavy;
    // Its surface joins the two smoothly.
    let flat = below / size - film;
    let join = clamp(0.5 + 0.5 * (flat - round) / 5.0, 0.0, 1.0);
    let joined = mix(flat, round, join) - 5.0 * join * (1.0 - join) * heavy;
    return ink(size * joined) * step(0.3, max(film, 4.8 * heavy - abs(dx)));
}

/// The side of `s` nearer to `x`: -1 for left, 1 for right.
fn nearer_side(s: Surface, x: f32) -> f32 {
    return select(1.0, -1.0, x < (s.min.x + s.max.x) * 0.5);
}

/// `p` measured along the border of `s`, from `from_x` on its top edge, round the corner on `side`
/// (-1 left, 1 right) and down: how far along it is, and how far outside the border.
fn border_path(p: vec2f, s: Surface, from_x: f32, side: f32) -> vec2f {
    let middle = (s.min.x + s.max.x) * 0.5;
    let half_width = (s.max.x - s.min.x) * 0.5;
    let q = vec2f((p.x - middle) * side, p.y - s.min.y);
    let turn = half_width - s.radius;
    let start = (from_x - middle) * side;
    if (q.x <= turn) {
        return vec2f(q.x - start, -q.y);
    }
    if (q.y < s.radius) {
        let v = q - vec2f(turn, s.radius);
        return vec2f(turn - start + s.radius * atan2(v.x, -v.y), length(v) - s.radius);
    }
    return vec2f(turn - start + s.radius * 0.5708 + q.y, q.x - half_width);
}

/// Coverage of a puddle on the top border of `s` at `from_x`. While `t` is negative it rests there,
/// `full` (0 to 1) of what it can hold. From 0 it has grown too heavy: it creeps to the nearer
/// side, gathers at the corner until a heavy drop hangs there, falls down the side and is gone `lasts` seconds later.
fn puddle(p: vec2f, s: Surface, from_x: f32, full: f32, t: f32, lasts: f32, size: f32) -> f32 {
    if (full <= 0.0 || t >= lasts || p.y < s.min.y - 20.0 * size) {
        return 0.0;
    }
    let k = max(t, 0.0) / lasts;
    let side = nearer_side(s, from_x);
    let at = border_path(p, s, from_x, side);
    // Where the corner is turned, and where the straight side ends.
    let edge = border_path(vec2f(select(s.min.x, s.max.x, side > 0.0), s.min.y + s.radius), s, from_x, side).x;
    let end = edge + max(s.max.y - s.min.y - 2.0 * s.radius, 0.0);
    // It starts from rest, is held at the corner by its surface, then gravity takes it.
    let falling = clamp((k - 0.74) / 0.26, 0.0, 1.0);
    let head = edge * smoothstep(0.0, 0.42, k) + (end - edge) * falling * falling;
    // A round puddle draws out into a rounded front with a long tail, thinner as it gets longer.
    let drawn = smoothstep(0.03, 0.3, k);
    // At the corner the tail drains into the drop, which swells until it lets go.
    let held = smoothstep(0.34, 0.72, k) * (1.0 - smoothstep(0.0, 0.5, falling));
    let gone = 1.0 - smoothstep(0.75, 1.0, falling);
    let wide = size * (8.0 + 16.0 * full);
    let front = mix(wide, mix(6.0, 15.0, held) * size, drawn);
    let back = mix(wide, mix(75.0, 24.0, held) * size, drawn) * mix(0.3, 1.0, gone);
    let high = size * mix(6.5 * sqrt(full), 3.6 + 2.8 * held, drawn) * gone;
    let from_head = at.x - head;
    let u = min(abs(from_head) / select(back, front, from_head > 0.0), 1.0);
    let round = 1.0 - u * u;
    let tail = mix(round, pow(1.0 - u, 1.7), drawn);
    let thick = high * select(tail, round, from_head > 0.0);
    return ink(at.y - thick) * step(-1.0, at.y) * step(0.3, thick);
}

/// Coverage of liquid that gathers on the top border of `s` at `from_x`, then creeps to the nearer
/// side, drips down it and is gone, `t` seconds into the `lasts` it takes.
fn run_off(p: vec2f, s: Surface, from_x: f32, t: f32, lasts: f32, size: f32) -> f32 {
    let gather = lasts * 0.35;
    return puddle(p, s, from_x, clamp(t / gather, 0.0, 1.0), t - gather, lasts - gather, size);
}

fn _fx_linear(c: vec3f) -> vec3f {
    return select(pow((c + 0.055) / 1.055, vec3f(2.4)), c / 12.92, c <= vec3f(0.04045));
}

@vertex
fn _fx_vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let p = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(p * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn _fx_fs(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let p = position.xy / fx.pixels_per_point;
    let drawn = effect(p);
    var alpha = clamp(drawn.a, 0.0, 1.0);
    if (alpha <= 0.001) {
        discard;
    }
    if (fx.host.kind == BACKGROUND) {
        alpha = min(alpha, BEHIND_APP);
    } else if (surface_at(MESSAGE, p).kind > 0.0) {
        alpha = min(alpha, BEHIND_MESSAGE);
    }
    if (fx.host.radius > 0.0) {
        alpha *= ink(surface_distance(p, fx.host));
    }
    let gamma = clamp(drawn.rgb, vec3f(0.0), vec3f(1.0));
    let color = select(gamma, _fx_linear(gamma), fx.is_srgb > 0.5);
    return vec4f(color * alpha, alpha);
}
