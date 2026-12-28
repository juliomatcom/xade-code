// @on background
// @replaces background_image

// What the live picture of the Circuit theme (`draw.wgsl`) and the one made beforehand of all that
// never moves (`bake.wgsl`, with the parts of `circuit/model.rs`) share: where things are, how the
// camera sees them and the light of the room. After a change here, bake again: see `circuit.rs`.

struct Hit { t: f32, m: i32, c: vec3f, h: vec3f }

const CPU = vec2f(0.9, 3.9);
const CARD = vec3f(0.9, -4.7, 1.4);
const STICK = vec3f(-6.2, 0.6, 0.6);
/// From the middle of the card to each fan, and where their blades turn.
const FAN = 2.9;
const FAN_Y = -4.985;
const LOOK = vec3f(0.0, 0.6428, -0.7660);
const VIEW_UP = vec3f(0.0, 0.7660, 0.6428);
/// The part of the view the pictures show: the board, and a server at its right.
const LIGHT_MIN = vec2f(-8.7, -4.8);
const LIGHT_SIZE = vec2f(16.6, 9.6);
const SERVER = vec3f(0.9, 0.75, 0.24);
const SERVER_AT = vec3f(8.45, 1.2, 0.24);
/// The brightest light they hold.
const LIGHT_MOST = 4.0;

fn speck(p: vec2f) -> f32 { return fract(sin(dot(p, vec2f(12.99, 78.23))) * 43758.55); }

fn slab(ro: vec3f, rd: vec3f, c: vec3f, h: vec3f, m: i32, best: ptr<function, Hit>) {
  let inv = 1.0 / rd; let a = (c - ro) * inv; let k = abs(inv) * h;
  let lo = a - k; let hi = a + k;
  let n = max(max(lo.x, lo.y), lo.z); let f = min(min(hi.x, hi.y), hi.z);
  if (n < f && n > 0.0005 && n < (*best).t) { *best = Hit(n, m, c, h); }
}
fn passes(ro: vec3f, rd: vec3f, c: vec3f, h: vec3f) -> bool {
  let inv = 1.0 / rd; let a = (c - ro) * inv; let k = abs(inv) * h;
  let lo = a - k; let hi = a + k; let f = min(min(hi.x, hi.y), hi.z);
  return f > 0.0 && max(max(lo.x, lo.y), lo.z) < f;
}
/// The face of a box `l` is on, and which way it looks with its edges rounded off by `round`.
fn boxed(l: vec3f, h: vec3f, round: f32) -> array<vec3f, 2> {
  let d = abs(l) - h; let top = max(max(d.x, d.y), d.z);
  let face = select(select(vec3f(0.0, 0.0, 1.0), vec3f(0.0, 1.0, 0.0), d.y >= top), vec3f(1.0, 0.0, 0.0), d.x >= top);
  let bevel = clamp(round, 0.0001, 0.6 * min(h.x, min(h.y, h.z)) + 0.0001);
  return array<vec3f, 2>(sign(l) * face, normalize(sign(l) * (face + smoothstep(vec3f(-bevel), vec3f(0.0), d) * (1.0 - face))));
}

fn panel(d: vec3f, axis: vec3f, size: vec2f, soft: f32) -> f32 {
  let k = dot(d, axis); if (k <= 0.01) { return 0.0; }
  let side = normalize(cross(axis, vec3f(0.0, 0.0, 1.0))); let v = cross(side, axis);
  let q = abs(vec2f(dot(d, side), dot(d, v)) / k) / size;
  return (1.0 - smoothstep(1.0 - soft, 1.0, q.x)) * (1.0 - smoothstep(1.0 - soft, 1.0, q.y));
}
/// The light of the room from `d`, as in a studio: a large soft box behind, which metal that looks
/// up mirrors, strips at both sides and a fill from the front, over a dark floor.
fn studio(d: vec3f) -> f32 {
  if (d.z < 0.0) { return 0.035 + 0.55 * max(-d.y, 0.0) * smoothstep(-0.95, -0.1, d.z); }
  return 0.04 + 0.06 * d.z
    + 1.25 * panel(d, normalize(vec3f(-0.12, 0.62, 0.78)), vec2f(0.75, 0.32), 0.6)
    + 3.2 * panel(d, normalize(vec3f(-0.75, 0.3, 0.6)), vec2f(0.16, 0.5), 0.4)
    + 2.6 * panel(d, normalize(vec3f(0.85, 0.25, 0.45)), vec2f(0.14, 0.5), 0.4)
    + 2.8 * panel(d, normalize(vec3f(-0.25, -0.72, 0.65)), vec2f(0.55, 0.22), 0.4);
}

/// Where the camera sees `p`, as `aim` takes it.
fn seen_at(p: vec3f) -> vec2f {
  let v = p + LOOK * 34.0;
  return vec2f(v.x, dot(v, VIEW_UP)) * 34.0 / (dot(v, LOOK) * 1.25);
}

/// The ray through `at` of the view, which goes right and up from its middle.
fn aim(at: vec2f) -> array<vec3f, 2> {
  let q = at * 1.25; let ro = LOOK * -34.0;
  return array<vec3f, 2>(ro, normalize(LOOK * 34.0 + vec3f(q.x, 0.0, 0.0) + VIEW_UP * q.y));
}
