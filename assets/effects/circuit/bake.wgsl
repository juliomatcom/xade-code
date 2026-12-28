// Makes the still part of the picture by following paths of light, with `scene.wgsl` before it and
// the parts of `circuit/model.rs`. The light of the room is in color. That of each live part is
// kept apart, so it can shine as much as it needs later: x the processor, y the memory, z the
// graphics card's memory, w the card at work.

struct Job { size: vec2u, first: u32, count: u32 }
struct Part {
  at: vec3f, form: f32,
  half: vec3f, round: f32,
  turn: vec4f,
  color: vec3f, rough: f32,
  metal: f32, grain: f32, role: f32, unused: f32,
  print: vec4f,
}
struct Node { low: vec3f, first: f32, high: vec3f, count: f32 }
@group(0) @binding(0) var<uniform> job: Job;
@group(0) @binding(1) var<storage, read_write> sums: array<vec4f>;
@group(0) @binding(6) var<storage, read_write> own_sums: array<vec4f>;
@group(0) @binding(2) var<storage, read> parts: array<Part>;
@group(0) @binding(3) var<storage, read> nodes: array<Node>;
@group(0) @binding(4) var sheet: texture_2d<f32>;
@group(0) @binding(5) var smooth_sampler: sampler;

const CORES = 1; const MEMORY = 2; const CARD_MEMORY = 3; const CARD_GLOW = 4; const ROTOR = 5;

var<private> rng: u32;
fn rnd() -> f32 {
  rng = rng * 747796405u + 2891336453u;
  let w = ((rng >> ((rng >> 28u) + 4u)) ^ rng) * 277803737u;
  return f32(((w >> 22u) ^ w) >> 8u) / 16777216.0;
}
fn ball() -> vec3f {
  let z = rnd() * 2.0 - 1.0; let a = rnd() * 6.28318; let r = sqrt(max(1.0 - z * z, 0.0));
  return vec3f(r * cos(a), r * sin(a), z);
}
fn turned(q: vec4f, v: vec3f) -> vec3f { return v + 2.0 * cross(q.xyz, cross(q.xyz, v) + q.w * v); }
fn back(q: vec4f, v: vec3f) -> vec3f { return turned(vec4f(-q.xyz, q.w), v); }

const NEAR = 0.0006;
/// How far along the ray the part `i` is, from outside or inside; a huge number for never.
fn reach(i: u32, ro: vec3f, rd: vec3f) -> f32 {
  let form = i32(parts[i].form); let half = parts[i].half; let turn = parts[i].turn;
  let o = back(turn, ro - parts[i].at); var d = back(turn, rd);
  d = select(d, vec3f(1e-7), abs(d) < vec3f(1e-7));
  if (form != 1) {
    let a = -o / d; let k = abs(half / d);
    let n = max(max(a.x - k.x, a.y - k.y), a.z - k.z); let f = min(min(a.x + k.x, a.y + k.y), a.z + k.z);
    if (n > f || f < NEAR) { return 1e9; }
    if (form == 0) { return select(f, n, n > NEAR); }
    // With a hole: in through it, onto its wall or out again.
    let r = parts[i].print.x; let p = o + d * max(n, 0.0);
    if (dot(p.xy, p.xy) > r * r) { return select(1e9, n, n > NEAR); }
    let qa = dot(d.xy, d.xy); let qb = dot(o.xy, d.xy); let qc = dot(o.xy, o.xy) - r * r;
    let t = (-qb + sqrt(max(qb * qb - qa * qc, 0.0))) / qa;
    return select(1e9, t, t > NEAR && t < f);
  }
  var best = 1e9;
  for (var side = -1.0; side < 2.0; side += 2.0) {
    let t = (side * half.z - o.z) / d.z; let p = o.xy + d.xy * t; let r = dot(p, p);
    if (t > NEAR && t < best && r <= half.x * half.x && r >= half.y * half.y) { best = t; }
  }
  let qa = dot(d.xy, d.xy); let qb = dot(o.xy, d.xy);
  for (var wall = 0; wall < 2; wall++) {
    let r = select(half.x, half.y, wall == 1); if (r <= 0.0) { continue; }
    let q = qb * qb - qa * (dot(o.xy, o.xy) - r * r); if (q <= 0.0) { continue; }
    for (var side = -1.0; side < 2.0; side += 2.0) {
      let t = (-qb + side * sqrt(q)) / qa;
      if (t > NEAR && t < best && abs(o.z + d.z * t) <= half.z) { best = t; }
    }
  }
  return best;
}

struct Met { t: f32, i: i32 }
/// The first part a ray meets before `most`; any will do when `any_one`. What `hidden` says is
/// drawn live, so the picture leaves it out.
fn trace(ro: vec3f, rd: vec3f, most: f32, any_one: bool, hidden: bool) -> Met {
  var met = Met(most, -1); let inv = 1.0 / select(rd, vec3f(1e-7), abs(rd) < vec3f(1e-7));
  var stack: array<u32, 32>; var depth = 1; stack[0] = 0u;
  while (depth > 0) {
    depth--; let node = nodes[stack[depth]];
    let a = (node.low - ro) * inv; let b = (node.high - ro) * inv; let lo = min(a, b); let hi = max(a, b);
    let n = max(max(lo.x, lo.y), lo.z); let f = min(min(hi.x, hi.y), hi.z);
    if (n > f || f < 0.0 || n > met.t) { continue; }
    let first = u32(node.first); let count = u32(node.count);
    if (count == 0u) { stack[depth] = first; stack[depth + 1] = first + 1u; depth += 2; continue; }
    for (var i = first; i < first + count; i++) {
      if (hidden && i32(parts[i].role) == CORES) { continue; }
      let t = reach(i, ro, rd);
      if (t < met.t) { met = Met(t, i32(i)); if (any_one) { return met; } }
    }
  }
  return met;
}

fn wave(p: vec2f) -> f32 {
  let i = floor(p); let f = fract(p); let u = f * f * (3.0 - 2.0 * f);
  return mix(mix(speck(i), speck(i + vec2f(1.0, 0.0)), u.x), mix(speck(i + vec2f(0.0, 1.0)), speck(i + 1.0), u.x), u.y);
}

struct Face { n: vec3f, g: vec3f, color: vec3f, rough: f32, metal: f32, glow: f32 }
fn face(i: u32, p: vec3f) -> Face {
  let part = parts[i]; let l = back(part.turn, p - part.at); let h = part.half; let grain = i32(part.grain);
  var g: vec3f; var n: vec3f;
  if (part.form == 1.0) {
    let r = length(l.xy); let out = vec3f(l.xy / max(r, 1e-5), 0.0);
    let from_cap = abs(l.z) - h.z; let bevel = max(part.round, 0.0001);
    if (from_cap > -0.0004) {
      g = vec3f(0.0, 0.0, sign(l.z));
      n = normalize(g + out * smoothstep(-bevel, 0.0, r - h.x) - out * step(0.001, h.y) * smoothstep(-bevel, 0.0, h.y - r));
    } else {
      g = select(out, -out, h.y > 0.0 && abs(r - h.y) < abs(r - h.x));
      n = normalize(g + vec3f(0.0, 0.0, sign(l.z)) * smoothstep(-bevel, 0.0, from_cap));
    }
  } else if (part.form == 2.0 && length(l.xy) < part.print.x + 0.0005 && abs(l.z) < h.z - 0.0004) {
    g = vec3f(-normalize(l.xy), 0.0); n = g;
  } else {
    let sides = boxed(l, h, part.round); g = sides[0]; n = sides[1];
    if (part.form == 2.0) { let r = length(l.xy); n = normalize(n - vec3f(l.xy / r, 0.0) * (1.0 - smoothstep(0.0, 0.05, r - part.print.x))); }
  }
  var f = Face(n, g, part.color, part.rough, part.metal, 0.0);
  let seed = part.at.xy * 7.3;
  if (grain == 1 && g.z > 0.5) {
    // The lacquer rises over what is etched under it.
    let uv = vec2f(p.x + 9.6, 7.2 - p.y) / 16.4; let e = 0.75 / 4096.0;
    let ink = textureSampleLevel(sheet, smooth_sampler, uv, 0.0).rgb;
    let dx = textureSampleLevel(sheet, smooth_sampler, uv + vec2f(e, 0.0), 0.0).r - textureSampleLevel(sheet, smooth_sampler, uv - vec2f(e, 0.0), 0.0).r;
    let dy = textureSampleLevel(sheet, smooth_sampler, uv + vec2f(0.0, e), 0.0).r - textureSampleLevel(sheet, smooth_sampler, uv - vec2f(0.0, e), 0.0).r;
    f.n = normalize(n + vec3f(-dx, dy, 0.0) * 0.3 + vec3f(wave(p.xy * 55.0) - 0.5, wave(p.yx * 55.0 + 9.0) - 0.5, 0.0) * 0.006);
    f.color = part.color * (0.8 + 0.4 * wave(p.xy * 0.8)) + vec3f(0.006, 0.07, 0.031) * ink.r;
    if (ink.b > 0.3) { f.color = mix(f.color, vec3f(0.14, 0.1, 0.045), ink.b); f.metal = ink.b; f.rough = 0.32; }
    f.color = mix(f.color, vec3f(0.5, 0.53, 0.48), min(ink.g * 1.1, 1.0));
  }
  if (grain == 2 || grain == 3) {
    let along = select(l.xzy, l.yzx, grain == 3);
    let line = wave(vec2f(along.x * 2.0, (along.y + along.z) * 130.0) + seed) + 0.6 * wave(vec2f(along.x * 5.0, (along.y + along.z) * 300.0) + seed) - 0.8;
    let across = select(vec3f(0.0, 0.7, 0.7), vec3f(0.7, 0.0, 0.7), grain == 3);
    f.n = normalize(n + across * line * 0.11); f.color *= 1.0 + 0.16 * line;
  }
  if (grain == 5) {
    let r = length(l.xy); let line = wave(vec2f(r * 190.0, 1.0) + seed) - 0.5;
    if (abs(g.z) > 0.5) { f.n = normalize(n + vec3f(l.xy / max(r, 1e-4), 0.0) * line * 0.22); }
  }
  if (grain == 6) {
    let q = l.xy * 90.0 + l.z * 70.0;
    f.n = normalize(n + (vec3f(wave(q), wave(q + 31.0), wave(q + 67.0)) - 0.5) * 0.07);
  }
  if (grain == 4) {
    if (g.z > 0.5) {
      let size = select(h.xy, h.xx, part.form == 1.0);
      let at = vec2f(l.x, -l.y) / size * 0.5 + 0.5;
      let ink = textureSampleLevel(sheet, smooth_sampler, mix(part.print.xy, part.print.zw, at), 0.0).rgb;
      f.color = mix(mix(f.color, vec3f(0.55, 0.57, 0.53), ink.g), vec3f(0.004), ink.r);
      f.metal = part.metal * (1.0 - max(ink.r, ink.g)); f.glow = ink.b;
    }
    if (part.metal > 0.5) {
      let line = wave(vec2f(l.x * 2.0, l.y * 150.0) + seed) - 0.5;
      f.n = normalize(n + vec3f(0.0, line * 0.12, 0.0));
    }
  }
  if (i32(part.role) == CARD_GLOW && grain != 4) { f.glow = 1.0; }
  f.n = turned(part.turn, f.n); f.g = turned(part.turn, g);
  return f;
}

struct Seen { room: vec3f, own: vec4f, ground: f32 }
fn path(cell: vec2u) -> Seen {
  let uv = (vec2f(cell) + vec2f(rnd(), rnd())) / vec2f(job.size);
  let ray = aim((LIGHT_MIN + uv * LIGHT_SIZE) * vec2f(1.0, -1.0));
  var ro = ray[0]; var rd = ray[1]; var seen = Seen(vec3f(0.0), vec4f(0.0), 0.0);
  var carry = vec3f(1.0); var mirror = false; var first = true;
  for (var i = 0; i < 7; i++) {
    let met = trace(ro, rd, 1e8, false, first);
    if (met.i < 0) {
      // Past the board nothing hides the lines.
      if (first) { seen.ground = 1.0; } else { seen.room += carry * studio(rd); }
      break;
    }
    let part = u32(met.i); let role = i32(parts[part].role); let p = ro + rd * met.t;
    let amount = dot(carry, vec3f(0.35, 0.55, 0.1));
    if (first && p.z < 0.012) { seen.ground = 1.0; }
    if (role == CORES) { if (mirror) { seen.own.x += amount * 0.8; } break; }
    var f = face(part, p);
    if (role == MEMORY || role == CARD_MEMORY) {
      if (!first) { if (mirror) { seen.own[role - 1] += amount * 1.1; } break; }
      // Clear glass: some is mirrored, the rest is bent through the vessel and out again.
      if (rnd() < 0.04 + 0.9 * pow(1.0 + dot(rd, f.n), 5.0)) { rd = reflect(rd, f.n); ro = p + f.g * 0.002; mirror = true; first = false; continue; }
      let inside = refract(rd, f.n, 0.71); let t = reach(part, p + inside * 0.002, inside);
      let q = p + inside * (0.002 + t); let l = q - parts[part].at;
      let axis = turned(parts[part].turn, vec3f(0.0, 0.0, 1.0)); let out = normalize(l - axis * dot(l, axis));
      rd = refract(inside, -out, 1.0 / 0.71); if (dot(rd, rd) < 0.5) { rd = reflect(inside, -out); }
      ro = q + rd * 0.004; carry *= vec3f(0.72, 0.8, 0.75); first = false; mirror = true; continue;
    }
    if (f.glow > 0.0 && (first || mirror)) { seen.own.w += amount * f.glow * 1.3; }
    if (role == ROTOR) {
      // The blades are drawn later; this is the light that falls on them.
      if (first) { carry = vec3f(0.5); f.metal = 0.0; f.n = f.g; }
      else { f.color = vec3f(0.02); }
    }
    let shown = first && role == ROTOR; first = false;
    if (dot(rd, f.n) > -0.02) { f.n = f.g; }
    let facing = clamp(1.0 + dot(rd, f.n), 0.0, 1.0);
    let base = mix(vec3f(select(0.04, 0.011, parts[part].grain == 1.0)), f.color, f.metal);
    let shine = base + (1.0 - base) * pow(facing, 5.0) * (1.0 - f.rough) * (1.0 - f.rough);
    let odds = select(clamp(max(shine.x, max(shine.y, shine.z)) * 2.0, 0.08, 0.6), 1.0, f.metal > 0.5);
    ro = p + f.g * 0.0015;
    if (!shown && rnd() < odds) {
      rd = normalize(reflect(rd, f.n) + f.rough * f.rough * 1.1 * ball());
      carry *= shine / odds; mirror = true;
      if (dot(rd, f.g) <= 0.0) { break; }
      continue;
    }
    if (!shown) { carry *= f.color * (1.0 - shine) / (1.0 - odds); }
    mirror = false;
    // Straight from one of the live parts.
    let pick = i32(rnd() * 3.999); let x = rnd() * 2.0 - 1.0; let y = rnd() * 2.0 - 1.0; let e = select(-1.0, 1.0, rnd() > 0.5);
    var at = vec3f(CPU.x + 1.05 * x, CPU.y + 1.06 * e, 0.6 + 0.25 * y); var out = vec3f(0.0, e, 0.0); var power = 5.0;
    if (pick == 1) { out = vec3f(e, 0.0, 0.0); at = vec3f(STICK.x + STICK.z * floor(rnd() * 1.999) + 0.195 * e, STICK.y + 3.1 * x, 1.6); power = 9.0; }
    if (pick == 2) { out = vec3f(0.0, 0.9 * e, -0.436); at = vec3f(CARD.x - 0.6 + 3.4 * x, CARD.y, 2.74) + out * 0.225; power = 9.0; }
    if (pick == 3) { let a = 3.14159 * x; out = vec3f(0.0, -1.0, 0.0); at = vec3f(CARD.x + FAN * e + 0.97 * cos(a), -5.24, CARD.z + 0.97 * sin(a)); power = 2.5; }
    let to = at - ro; let dist = length(to); let dir = to / dist;
    let shares = max(dot(f.n, dir), 0.0) * max(-dot(dir, out), 0.0);
    if (shares > 0.0 && dot(f.g, dir) > 0.0 && trace(ro, dir, dist - 0.012, true, false).i < 0) {
      seen.own[pick] += dot(carry, vec3f(0.35, 0.55, 0.1)) * power * 4.0 * shares / (3.14159 * max(dist * dist, 0.04));
    }
    rd = normalize(f.n + ball() * 0.999);
    if (dot(rd, f.g) <= 0.0) { break; }
  }
  seen.room = min(seen.room, vec3f(LIGHT_MOST)); seen.own = min(seen.own, vec4f(LIGHT_MOST));
  return seen;
}

@compute @workgroup_size(8, 8)
fn bake(@builtin(global_invocation_id) id: vec3u) {
  if (any(id.xy >= job.size)) { return; }
  let at = id.y * job.size.x + id.x;
  rng = at * 1973u + job.first * 26699u + 7u;
  rng ^= u32(rnd() * 16777216.0) << 8u;
  for (var i = 0u; i < job.count; i++) {
    let seen = path(id.xy);
    sums[at] += vec4f(seen.room, seen.ground);
    own_sums[at] += seen.own;
  }
}
