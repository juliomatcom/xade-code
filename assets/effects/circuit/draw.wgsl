
// ----- the live picture: how busy each part is, and the way out to the providers. All that stands
// still comes from the picture made beforehand. -----

/// Green while there is plenty left, then yellow, then red.
fn glow(usage: f32) -> vec3f {
  let warm = mix(vec3f(0.21, 0.80, 0.004), vec3f(0.95, 0.60, 0.006), smoothstep(0.55, 0.75, usage));
  return mix(warm, vec3f(1.0, 0.045, 0.012), smoothstep(0.78, 0.92, usage)) * (0.85 + 0.35 * usage);
}
/// The processor is four by four blocks: each is as busy as the cores it stands for, a share of
/// all there are. A load that is not known is unlit, like none.
var<private> heats: array<f32, 16>;
fn heat(i: i32) -> f32 { return heats[clamp(i, 0, 15)]; }
/// Once for a pixel, as every ray asks for all of them.
fn read_heats() { for (var i = 0; i < 16; i++) { heats[i] = max(core_band(i, 16), 0.0); } }
const BLOCK = 0.53;
/// The nearest block, each `grown` to all sides.
fn cores(ro: vec3f, rd: vec3f, nearest: f32, grown: f32) -> Hit {
  var b = Hit(nearest, -1, vec3f(0.0), vec3f(1.0));
  if (!passes(ro, rd, vec3f(CPU, 0.85), vec3f(1.1, 1.1, 0.53))) { return b; }
  for (var i = 0; i < 16; i++) {
    let tall = 0.05 + 0.45 * heat(i);
    let at = CPU + BLOCK * (vec2f(f32(i % 4), f32(i / 4)) - 1.5);
    slab(ro, rd, vec3f(at, 0.34 + tall), vec3f(vec2f(BLOCK * 0.435), tall) + grown, i, &b);
  }
  return b;
}
/// A block of smoked glass, lit from inside by what its core does.
fn core_color(b: Hit, ro: vec3f, rd: vec3f) -> vec3f {
  let p = ro + rd * b.t; let l = p - b.c; let sides = boxed(l, b.h, 0.03); let g = sides[0]; let n = sides[1];
  let load = heat(b.m); let lit = glow(load);
  let r = reflect(rd, n); let other = cores(p + g * 0.004, r, 1e5, 0.0);
  var seen = vec3f(0.9, 1.0, 0.94) * studio(r);
  if (other.m >= 0) { let near = heat(other.m); seen = glow(near) * (0.08 + 0.5 * near); }
  let shine = 0.05 + 0.75 * pow(clamp(1.0 + dot(rd, n), 0.0, 1.0), 5.0);
  let rest = b.h - abs(l); let up = clamp((l.z + b.h.z) / (2.0 * b.h.z), 0.0, 1.0);
  var inside = 0.0; var edge = 0.0;
  if (g.z > 0.5) {
    // The core itself, under the glass: rows of tiny cells around a bright middle.
    let q = l.xy / b.h.xy; let frame = max(abs(q.x), abs(q.y)); edge = min(rest.x, rest.y);
    let cell = fract(l.xy * 21.0) - 0.5; let on = speck(floor(l.xy * 21.0) + f32(b.m));
    let dots = 1.0 - smoothstep(0.28, 0.42, max(abs(cell.x), abs(cell.y)));
    let tick = step(0.35, fract(on * 7.0 + fx.time * (0.3 + on) * 0.5 + fx.flow.cpu * 2.0 * on));
    let field = 1.0 - smoothstep(0.62, 0.7, frame);
    inside = field * (0.05 + (0.12 + 0.75 * load) * dots * (0.45 + 0.55 * tick) * (0.6 + 0.4 * on))
      + (0.03 + 0.4 * load) * exp(-dot(q, q) * 2.2) + 0.5 * (0.2 + load) * (1.0 - smoothstep(0.015, 0.05, abs(frame - 0.78)));
  } else {
    edge = min(select(rest.x, rest.y, abs(g.x) > 0.5), rest.z);
    let across = select(l.x / b.h.x, l.y / b.h.y, abs(g.x) > 0.5);
    let layers = 0.75 + 0.25 * smoothstep(0.25, 0.4, abs(fract((l.z + b.h.z) * 14.0) - 0.5));
    inside = (0.02 + 0.36 * load) * (0.12 + 0.88 * up * up) * (1.0 - 0.55 * across * across) * layers;
  }
  let rim = 1.0 - smoothstep(0.008, 0.026, edge);
  return seen * shine + lit * (inside + (0.1 + 0.55 * load) * rim) + vec3f(0.004, 0.006, 0.005);
}

/// The bubbles at a point of a vessel, `across` from its middle line: their bright rims, how much
/// they cover, and the spot of light on each. Few and slow while there is room, many and fast as it
/// fills. They rise along a standing vessel, and across one that lies on its side.
fn bubbles(along: f32, across: f32, lies: bool, level: f32, boil: f32) -> vec3f {
  var sum = vec3f(0.0); let many = 0.10 + 0.62 * smoothstep(0.1, 0.95, level);
  for (var i = 0; i < 3; i++) {
    let f = f32(i); let size = 5.5 + 3.5 * f; let rise = boil * (1.0 + 0.35 * f) * select(1.0, 0.45, lies);
    // Every column of them at its own pace.
    let up = select(along, across, lies); let side = select(across, along, lies) * size + 0.37 * f + 0.5;
    let column = floor(side); let own = speck(vec2f(column, f + 3.0));
    let y = up * size - (rise * (0.7 + 0.6 * own) + 9.0 * own) * size * 0.5; let id = vec2f(column + 17.0 * f, floor(y));
    let here = speck(id + 11.0); let there = smoothstep(here - 0.02, here + 0.06, many);
    if (there <= 0.0) { continue; }
    let radius = (0.12 + 0.17 * speck(id + 3.0)) * there;
    let sway = 0.14 * sin(boil * 3.0 + 6.28 * speck(id + 5.0));
    let at = vec2f(fract(side) - 0.5 + (speck(id) - 0.5) * 0.25 + sway, fract(y) - 0.5 + (speck(id + 7.0) - 0.5) * 0.3);
    let e = length(at) / radius; let inside = 1.0 - smoothstep(0.85, 1.05, e);
    let spot = length(select(at, at.yx, !lies) / radius - vec2f(-0.3, 0.35));
    sum += vec3f(inside * smoothstep(0.45, 0.92, e), inside, 1.0 - smoothstep(0.12, 0.3, spot));
  }
  return min(sum, vec3f(1.0));
}

/// What a vessel `ro` looks at holds, over what shows through it: how much of that it covers, and
/// its own light. It lies along x when `lie_x`, or else along y, and is filled up to `level`. It stirs
/// as fast as the clock `time` runs, and boils as fast as `boil` does: the fuller, the hotter.
struct Liquid { light: vec3f, cover: f32 }
fn liquid(ro: vec3f, rd: vec3f, c: vec3f, lie_x: bool, half_len: f32, r: f32, level: f32, time: f32, boil: f32) -> Liquid {
  var none = Liquid(vec3f(0.0), 0.0);
  if (level < 0.0) { return none; }
  let l = ro - c; let o = select(l.yxz, l, lie_x); let d = select(rd.yxz, rd, lie_x);
  let a = dot(d.yz, d.yz); let b = dot(o.yz, d.yz); let miss = dot(o.yz, o.yz) - b * b / a;
  let inner = r * 0.86; let q = 1.0 - miss / (inner * inner);
  if (q <= 0.0) { return none; }
  let t = (-b - sqrt(q * a) * inner) / a; let hit = o + d * t;
  if (abs(hit.x) > half_len) { return none; }
  let n = vec3f(0.0, hit.yz / inner); let bent = refract(d, n, 0.75);
  let deep = -2.0 * inner * dot(bent, n) / max(dot(bent.yz, bent.yz), 0.2);
  let mid = hit.x + bent.x * deep * 0.5; let height = hit.z / inner;
  let front = half_len * (2.0 * level - 1.0) + (0.03 * sin(time * 1.9 + height * 2.5) + 0.03 * level * sin(boil * 5.0 - height * 5.0)) * smoothstep(0.0, 0.05, level);
  let wet = 1.0 - smoothstep(-0.012, 0.012, mid - front);
  // Slow swirls, light gathered by the round glass, and bubbles that rise.
  let swirl = sin(mid * 5.0 - time * 0.9 + 2.2 * sin(height * 3.0 + mid * 2.3 + time * 0.7)) * sin(mid * 2.1 + height * 4.0 - time * 0.5);
  let thick = 1.0 - exp(-1.5 * deep / inner);
  let caustic = exp(-pow((height + 0.55 + 0.08 * swirl) * 4.5, 2.0));
  // Across as the viewer sees it: one that lies along y from above, the other from its side.
  let across = select(hit.y / inner, height, lie_x);
  let foam = bubbles(mid, across * inner, lie_x, level, boil);
  // Near the round wall they are seen from the side, and fade.
  let bubble = foam * (1.0 - smoothstep(0.75, 0.98, abs(across)));
  let body = 0.05 + 0.24 * thick * (0.75 + 0.45 * swirl) - 0.07 * height + 0.5 * caustic;
  let lip = exp(-pow((mid - front) / 0.03, 2.0)) * smoothstep(0.0, 0.03, level);
  let shine = 0.35 * exp(-pow((height - 0.62) * 9.0, 2.0));
  none.light = glow(level) * (wet * (max(body, 0.05) * (1.0 - 0.45 * bubble.y) + 0.6 * bubble.x) + 0.75 * lip) + vec3f(0.8, 0.9, 0.85) * (shine + 0.55 * bubble.z) * wet;
  none.cover = wet * (0.55 + 0.35 * thick);
  return none;
}

/// Never of none, which the room is shared by.
fn place(i: i32) -> vec2f { return max(provider_place(i), vec2f(0.0, 1.0)); }
/// From the middle of all that are shown, the first one above.
fn rank(at: vec2f) -> f32 { return (at.y - 1.0) * 0.5 - at.x; }
fn spacing(at: vec2f) -> f32 { return min(2.4, 9.6 / at.y); }
fn server_y(at: vec2f) -> f32 { return 1.2 - 0.12 * (at.y - 1.0) + spacing(at) * rank(at); }
fn server_size(at: vec2f) -> vec3f { let less = min(1.0, spacing(at) / 1.95); return SERVER * vec3f(less, less, 1.0); }
/// The middle of a server: its left side always in the same place.
fn server_at(at: vec2f) -> vec3f { return vec3f(7.55 + server_size(at).x, server_y(at), SERVER.z); }

/// The lines of one bundle around a point: how far the nearest is, and sums over all their pieces,
/// where near ones weigh most. What is taken from the sums has no edge where two pieces meet.
struct Lines { away: f32, weight: f32, along: f32 }
/// A piece from `a` to `b`, which goes from `start` to `end` of the way.
fn lane(p: vec2f, a: vec2f, b: vec2f, start: f32, end: f32, all: ptr<function, Lines>) {
  let ab = b - a; let k = clamp(dot(p - a, ab) / max(dot(ab, ab), 1e-6), 0.0, 1.0);
  let to = p - a - ab * k; let away = dot(to, to); let near = 1.0 / (away + 1e-4); let weight = near * near;
  (*all).away = min((*all).away, sqrt(away)); (*all).weight += weight; (*all).along += weight * mix(start, end, k);
}
/// Between the lines that run together.
const LINE_GAP = 0.09;
/// The side of a corner cut at 45 degrees, as etched ones are, and how long the cut is.
const CUT = 0.16; const CUT_LONG = 0.226;
/// How far a line still glows.
const GLOWS = 0.3;
/// Whether `p` is in a box or so near that a line in it still glows there.
fn near(p: vec2f, lo: vec2f, hi: vec2f) -> bool { return all(p > lo - GLOWS - LINE_GAP) && all(p < hi + GLOWS + LINE_GAP); }
/// The light of the lines on the board: two to the memory, three to the graphics card, as close as
/// the pairs to the providers. Those of a bundle are measured along its middle, so they are lit
/// side by side, around corners too.
fn wires(p: vec2f) -> vec3f {
  var sum = vec3f(0.0);
  if (near(p, vec2f(-5.4, 3.59), vec2f(-0.4, 3.59))) {
    var r = Lines(9.0, 0.0, 0.0);
    for (var i = 0; i < 2; i++) {
      let y = 3.59 + LINE_GAP * (f32(i) - 0.5);
      lane(p, vec2f(-0.4, y), vec2f(-5.4, y), 0.0, 5.0, &r);
    }
    sum += light_of(r, 0);
  }
  if (near(p, vec2f(-3.24, 1.95), vec2f(-0.09, 2.6)) || near(p, vec2f(-3.24, -4.2), vec2f(-3.24, 1.95))) {
    var r = Lines(9.0, 0.0, 0.0);
    let first = 0.65 - CUT; let second = first + CUT_LONG; let third = second + 3.15 - 2.0 * CUT; let last = third + CUT_LONG;
    for (var i = 0; i < 3; i++) {
      let o = LINE_GAP * (f32(i) - 1.0);
      let sx = -0.09 + o; let gy = 1.95 - o; let gx = -3.24 + o;
      lane(p, vec2f(sx, 2.6), vec2f(sx, gy + CUT), 0.0, first, &r);
      lane(p, vec2f(sx, gy + CUT), vec2f(sx - CUT, gy), first, second, &r);
      lane(p, vec2f(sx - CUT, gy), vec2f(gx + CUT, gy), second, third, &r);
      lane(p, vec2f(gx + CUT, gy), vec2f(gx, gy - CUT), third, last, &r);
      lane(p, vec2f(gx, gy - CUT), vec2f(gx, -4.2), last, last + 6.15 - CUT, &r);
    }
    sum += light_of(r, 1);
  }
  return sum;
}
/// The same for the pair of the provider `i`.
fn way_out(p: vec2f, i: i32) -> vec3f {
  var r = Lines(9.0, 0.0, 0.0);
  let at = place(i); let gap = min(0.28, 0.9 / at.y); let to = server_y(at); let from_middle = rank(at);
  let down = 3.55 + gap * at.x; let right = 6.1 - gap * from_middle;
  let mid = 1.2 + gap * from_middle; let bend = 7.25 - 0.12 * abs(from_middle);
  let first = right - CUT - 2.2; let second = first + CUT_LONG; let third = second + down - CUT - 1.8;
  let fourth = third + bend - 6.6; let last = fourth + abs(to - mid);
  for (var pair = 0; pair < 2; pair++) {
    let o = (f32(pair) - 0.5) * min(LINE_GAP, 0.45 * gap);
    let ny = down + o; let nx = right + o; let y = mid + o; let turn = bend - o * sign(to - mid);
    if (p.x < 6.8) {
      lane(p, vec2f(2.2, ny), vec2f(nx - CUT, ny), 0.0, first, &r);
      lane(p, vec2f(nx - CUT, ny), vec2f(nx, ny - CUT), first, second, &r);
      lane(p, vec2f(nx, ny - CUT), vec2f(nx, 1.8), second, third, &r);
    }
    if (p.x > 6.1) {
      lane(p, vec2f(6.6, y), vec2f(turn, y), third, fourth, &r);
      lane(p, vec2f(turn, y), vec2f(turn, to + o), fourth, last, &r);
      lane(p, vec2f(turn, to + o), vec2f(7.55, to + o), last, last + 7.55 - bend, &r);
    }
  }
  return light_of(r, i + 2);
}
fn wire_light(p: vec2f) -> vec3f {
  var sum = wires(p);
  let on_board = near(p, vec2f(2.2, 1.8), vec2f(6.8, 4.6)); let outside = near(p, vec2f(6.6, -5.0), vec2f(7.55, 7.4));
  if (!on_board && !outside) { return sum; }
  // Each on its own, so the glow of one does not end where the next begins.
  for (var i = 0; i < 6; i++) { if (fx.providers[i].shown >= 0.004) { sum += way_out(p, i); } }
  return sum;
}
/// How brightly a line on the board is lit. Soon as bright as one to a provider that answers: how
/// busy its part is shows in how fast the light runs.
fn awake(load: f32) -> f32 { return 0.4 + 0.6 * smoothstep(0.0, 0.4, load); }
/// The light of a bundle: 0 the memory's, 1 the graphics card's, from 2 on a provider's.
fn light_of(w: Lines, k: i32) -> vec3f {
  if (w.away > GLOWS) { return vec3f(0.0); }
  // Each moves only with the work of its own part: a provider's answer is no work for this
  // computer, so it moves just the way out to its server.
  var pace = awake(fx.load.cpu); var usage = fx.load.memory; var flow = fx.flow.cpu;
  if (k == 1) { pace = awake(fx.load.gpu); usage = fx.load.gpu; flow = fx.flow.gpu; }
  var shown = 1.0;
  if (k > 1) {
    let provider = fx.providers[k - 2];
    pace = provider.busy; usage = provider.quota; flow = provider.flow; shown = provider.shown;
  }
  let head = fract(fx.time * 0.03 + 1.5 * flow - w.along / w.weight * 0.22);
  let pulse = pow(1.0 - head, 5.0) * smoothstep(0.0, 0.07, head);
  let line = 1.0 - smoothstep(0.016, 0.034, w.away); let core = 1.0 - smoothstep(0.0, 0.02, w.away);
  // Only a thin shine beside the lines, even around their corners.
  let halo = exp(-1.0 / (sqrt(w.weight) * 0.006));
  let lit = glow(max(usage, 0.0));
  return shown * (lit * (line * (0.08 + 0.09 * pace + (0.05 + 0.5 * pace) * pulse) + halo * (0.003 + 0.006 * pace + 0.04 * pace * pulse))
    + (lit + 0.1) * core * pulse * (0.02 + 0.22 * pace));
}

/// The distance to a rounded rectangle.
fn plate(q: vec2f, lo: vec2f, hi: vec2f, r: f32) -> f32 {
  let d = abs(q - (lo + hi) * 0.5) - (hi - lo) * 0.5 + r;
  return length(max(d, vec2f(0.0))) + min(max(d.x, d.y), 0.0) - r;
}
fn fill(d: f32) -> f32 { return 1.0 - smoothstep(-0.008, 0.008, d); }

/// Where the servers stand and how large they are, once for a pixel.
var<private> stands: array<vec3f, 6>;
var<private> sizes: array<vec3f, 6>;
fn place_servers() {
  for (var i = 0; i < 6; i++) { let at = place(i); stands[i] = server_at(at); sizes[i] = server_size(at); }
}
fn servers(ro: vec3f, rd: vec3f, nearest: f32, grown: f32) -> Hit {
  var b = Hit(nearest, -1, vec3f(0.0), vec3f(1.0));
  if (!passes(ro, rd, vec3f(8.45, 0.9, SERVER.z), vec3f(SERVER.x, 6.5, SERVER.z))) { return b; }
  for (var i = 0; i < 6; i++) {
    if (fx.providers[i].shown < 0.004) { continue; }
    slab(ro, rd, stands[i], sizes[i] + grown, i, &b);
  }
  return b;
}
/// The look of a server: of the same spot on the one in the picture, with its own lamps and logo.
fn server_color(b: Hit, ro: vec3f, rd: vec3f) -> vec3f {
  let provider = fx.providers[b.m]; let on = provider.busy; let lit = glow(max(provider.quota, 0.0));
  let real = ro + rd * b.t - b.c; let g = boxed(real, b.h, 0.0)[0]; let l = real * SERVER / b.h;
  let still = textureSampleLevel(_fx_board, _fx_smooth, (seen_at(SERVER_AT + l) * vec2f(1.0, -1.0) - LIGHT_MIN) / LIGHT_SIZE, 0.0).rgb;
  var metal = still * still * still * LIGHT_MOST; var light = 0.0;
  if (g.y < -0.5) {
    let k = vec2f((l.x + 0.78) / 0.19, (l.z + 0.18) / 0.2); let id = floor(k); let f = (fract(k) - 0.5) * vec2f(0.19, 0.2);
    if (l.x < 0.36 && id.x >= 0.0 && id.y >= 0.0 && id.y < 2.0) {
      let beat = speck(vec2f(floor(fx.time * 1.5 + 12.0 * provider.flow + id.x * 0.37), id.x + id.y * 11.0 + f32(b.m) * 31.0));
      let away = length(f - vec2f(0.055, -0.045));
      light += (fill(away - 0.011) + 0.25 * exp(-away * 45.0)) * (0.5 + 2.6 * step(1.0 - 0.75 * on, beat));
    }
    let button = abs(length(vec2f(l.x - 0.72, l.z - 0.08)) - 0.05);
    light += fill(button - 0.007) * 1.6 + 0.3 * exp(-button * 40.0);
    light += (fill(abs(l.z + 0.216) - 0.008) + 0.2 * exp(-abs(l.z + 0.216) * 30.0)) * step(abs(l.x), 0.78) * (0.35 + 1.5 * on);
  } else if (g.z > 0.5) {
    let half = 0.3; let at = (real.xy / b.h.x * SERVER.x - vec2f(0.0, 0.02)) * vec2f(0.5, -0.5) / half + 0.5;
    let logo = provider_logo(b.m, at);
    metal = mix(metal, pow(logo.rgb, vec3f(2.2)) * (0.3 + 0.5 * on) + metal * 0.3, logo.a);
    let frame = abs(plate(l.xy, vec2f(-0.62, -0.32), vec2f(0.62, 0.42), 0.06));
    light += (0.5 * fill(frame - 0.004) + 0.10 * exp(-frame * 16.0)) * (0.2 + on) * (1.0 - logo.a);
  }
  return metal + lit * light;
}

/// Where the view is for the point `p` of the app: the board starts under the sidebar with the
/// memory beside it, and the servers stand at the right border, in a window of any shape.
fn view_at(p: vec2f) -> vec2f {
  let side = find_surface(SIDEBAR, false);
  let left = select(0.0, side.max.x, side.kind > 0.0);
  let top = select(44.0, side.min.y - 4.0, side.kind > 0.0);
  let low = fx.host.max.y - 28.0;
  let fits = max(vec2f(fx.host.max.x - left, low - top), vec2f(1.0)) / vec2f(13.6, 8.7);
  let unit = min(fits, fits.yx * vec2f(1.35, 1.25));
  return (p - vec2f(left, 0.5 * (top + low))) / unit - vec2f(5.6, -0.12);
}

/// The blades of a fan in the light that falls on them, `e` from its middle. They turn faster the
/// more of the card's memory is `held`, and more so while it works.
fn blades(e: vec2f, light: vec3f, load: f32, held: f32) -> vec3f {
  let r = length(e); let around = atan2(e.y, e.x); let spin = fx.time * 0.03 + 7.0 * fx.flow.gpu_memory + 3.0 * fx.flow.gpu;
  let count = 11.0; let turn = fract(around * count / 6.28318 - 1.5 * r * r - spin);
  // Swept and turning counterclockwise, tips first, as on a real card.
  // Each rises from its back edge to its front one, which catches the light, over a dark gap.
  let blade = smoothstep(0.0, 0.03, turn) * (1.0 - smoothstep(0.80, 0.84, turn));
  let facing = 0.55 + 0.45 * sin(around + 0.6 + 1.2 * turn);
  let edge = exp(-pow((turn - 0.78) / 0.025, 2.0)) + 0.35 * exp(-pow((turn - 0.04) / 0.03, 2.0));
  let still = 0.7 * blade * (0.05 + 0.22 * turn * turn * facing + 0.05 * sin(r * 38.0) * 0.2) + 0.7 * edge * blade * facing;
  let look = mix(still, 0.16 + 0.05 * facing, 0.6 * smoothstep(0.2, 0.9, max(load, held)));
  let depth = smoothstep(0.27, 0.42, r) * (1.0 - 0.55 * smoothstep(0.80, 0.93, r));
  return light * look * depth + glow(load) * load * 0.16 * smoothstep(0.35, 0.95, r) * (0.4 + 2.0 * look);
}

/// The block of the processor, when `block`, or else the server a ray meets.
fn moving(ray: array<vec3f, 2>, block: bool, grown: f32) -> Hit {
  if (block) { return cores(ray[0], ray[1], 1e6, grown); }
  return servers(ray[0], ray[1], 1e6, grown);
}
/// How far what a ray meets is from the nearest edge of the side it is on.
fn to_edge(b: Hit, ray: array<vec3f, 2>) -> f32 {
  let rest = b.h - abs(ray[0] + ray[1] * b.t - b.c);
  // The smallest is that side itself.
  return max(min(rest.x, rest.y), min(max(rest.x, rest.y), rest.z));
}
fn color_of(b: Hit, ray: array<vec3f, 2>, block: bool, under: vec3f) -> vec3f {
  if (b.m < 0) { return under; }
  if (block) { return core_color(b, ray[0], ray[1]); }
  return mix(under, server_color(b, ray[0], ray[1]), fx.providers[b.m].shown);
}

fn effect(p: vec2f) -> vec4f {
  let q = view_at(p);
  let ray = aim(q * vec2f(1.0, -1.0)); let ro = ray[0]; let rd = ray[1];
  let load = max(vec4f(fx.load.cpu, fx.load.memory, fx.load.gpu, fx.load.gpu_memory), vec4f(0.0));
  let uv = (q - LIGHT_MIN) / LIGHT_SIZE; var c = vec3f(0.0); var ground = 1.0;
  let floor = ro - rd * (ro.z / rd.z);
  // The server in the picture is only there to be copied.
  if (all(uv > vec2f(0.0)) && all(uv < vec2f(1.0)) && floor.x < 7.1) {
    // Kept as cube roots, which spends their few steps where the eye sees them.
    let still = textureSampleLevel(_fx_board, _fx_smooth, uv, 0.0); let own = textureSampleLevel(_fx_light, _fx_smooth, uv, 0.0);
    let room = still.rgb * still.rgb * still.rgb * LIGHT_MOST; let light = own * own * own * LIGHT_MOST;
    ground = still.a; c = room;
    // The blades, where the ray meets their plane inside a fan, in front of nothing but its hub.
    let at = ro + rd * ((FAN_Y - ro.y) / rd.y); let e = vec2f(abs(at.x - CARD.x) - FAN, at.z - CARD.z);
    let side = sign(at.x - CARD.x); let r = length(e);
    // The hub and the rim stand nearer to the viewer and hide some of them.
    let near = ro + rd * ((-5.14 - ro.y) / rd.y); let hub = length(vec2f(abs(near.x - CARD.x) - FAN, near.z - CARD.z));
    let lip = ro + rd * ((-5.2 - ro.y) / rd.y); let rim = length(vec2f(abs(lip.x - CARD.x) - FAN, lip.z - CARD.z));
    if (r < 0.925 && rim < 0.955) {
      let shown = smoothstep(0.29, 0.30, hub) * (1.0 - smoothstep(0.94, 0.955, rim)) * smoothstep(0.27, 0.3, r);
      c = mix(c, blades(vec2f(e.x * side, e.y), room * 2.0, load.z, load.w), shown);
    }
    c += glow(load.x) * light.x * load.x * 1.3 + glow(load.y) * light.y * (0.1 + load.y) + glow(load.w) * light.z * (0.1 + load.w)
      + glow(load.z) * light.w * (0.14 + 0.98 * load.z);
    for (var i = 0; i < 2; i++) {
      let held = liquid(ro, rd, vec3f(STICK.x + f32(i) * STICK.z, STICK.y, 1.6), false, 3.14, 0.19, fx.load.memory, 0.12 * fx.time + fx.flow.cpu, 0.08 * fx.time + fx.flow.memory + 3.7 * f32(i));
      c = c * (1.0 - held.cover) + held.light;
    }
    let held = liquid(ro, rd, vec3f(CARD.x - 0.6, CARD.y, 2.74), true, 3.44, 0.22, fx.load.gpu_memory, 0.12 * fx.time + 2.0 * fx.flow.gpu, 0.08 * fx.time + fx.flow.gpu_memory);
    c = c * (1.0 - held.cover) + held.light;
    let lid = ro + rd * ((0.845 - ro.z) / rd.z);
    if (abs(lid.x - 6.1) < 0.5 && abs(lid.y - 1.2) < 0.65) {
      // A lamp on the port for each line that goes through it.
      for (var i = 0; i < 6; i++) {
        let provider = fx.providers[i]; if (provider.shown < 0.004) { continue; }
        let spot = place(i); let gap = min(0.28, 0.9 / spot.y); let x = 6.1 - gap * rank(spot);
        let away = plate(lid.xy, vec2f(x - 0.18 * gap, 1.1), vec2f(x + 0.18 * gap, 1.3), 0.08 * gap);
        c += glow(max(provider.quota, 0.0)) * provider.shown * (0.3 + 0.9 * provider.busy) * (fill(away) + 0.25 * exp(-max(away, 0.0) * 22.0));
      }
    }
  }
  if (ground > 0.004) { c += wire_light(floor.xy) * ground; }
  let block = passes(ro, rd, vec3f(CPU, 0.85), vec3f(1.2, 1.2, 0.57));
  if (block || passes(ro, rd, vec3f(8.45, 0.9, SERVER.z), vec3f(SERVER.x + 0.1, 6.6, SERVER.z + 0.05))) {
    if (block) { read_heats(); } else { place_servers(); }
    let unit = (view_at(p + vec2f(0.0, 1.0)).y - q.y) / fx.pixels_per_point;
    // All a pixel larger, so one that begins or ends within this pixel shows. Only there the
    // color takes four rays to be smooth.
    let pixel = 1.6 * unit; let around = moving(ray, block, pixel);
    if (around.m >= 0) {
      let first = moving(ray, block, 0.0);
      if (first.m == around.m && to_edge(first, ray) > pixel) { c = color_of(first, ray, block, c); }
      else {
        var sum = vec3f(0.0);
        for (var i = 0; i < 4; i++) {
          let shift = vec2f(f32(i % 2) - 0.5 + 0.25 * (f32(i / 2) - 0.5) * 2.0, f32(i / 2) - 0.5 - 0.25 * (f32(i % 2) - 0.5) * 2.0) * 0.55;
          let near = aim((q + shift * unit) * vec2f(1.0, -1.0));
          let one = color_of(moving(near, block, 0.0), near, block, c); sum += one / (1.0 + max(one.x, max(one.y, one.z)));
        }
        c = sum * 0.25; c = c / max(1.0 - max(c.x, max(c.y, c.z)), 0.02);
      }
    }
  }
  c *= 1.35;
  c = clamp(c * (2.51 * c + 0.03) / (c * (2.43 * c + 0.59) + 0.14), vec3f(0.0), vec3f(1.0));
  return vec4f(pow(c, vec3f(1.0 / 2.2)), 1.0);
}
