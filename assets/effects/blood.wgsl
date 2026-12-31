// Blood gathers under the switch in the top bar and the selected session until drops are too heavy to hang.
// The charts' fall behind the chat under them and splash on its message box, where they gather in a
// puddle that runs off over its nearer side; with no box there, they splash on the bottom bar. The
// session's always do.
// Behind the app a heart beats beside the sidebar, and its veins carry every beat across.
// @on background
// @replaces background_image
// @on quota
// @needs quota status_bar
// @every 48 20
// @on sidebar
// @needs session status_bar
// @every 34 13

const DROPS: f32 = 3.0;
const FALL: f32 = 0.65;
// How long the full puddle holds before it breaks loose.
const REST: f32 = 1.6;
// Where blood drips from; each also seeds its own chance.
const FROM_QUOTA: f32 = 3.7;
const FROM_SESSION: f32 = 9.1;

// The moments the three drops let go, unevenly apart and other ones in every run.
fn let_go(place: f32) -> vec3f {
    let first = 2.6 + 1.4 * hash21(vec2f(fx.cycle, place + 17.9));
    let second = first + 1.5 + 1.5 * hash21(vec2f(fx.cycle, place + 23.1));
    let third = second + 1.5 + 1.5 * hash21(vec2f(fx.cycle, place + 31.7));
    return vec3f(first, second, third);
}

struct Drip {
    cover: f32,
    // The latest drop to land, from 0; -1 before the first. And the seconds since it did.
    landed: f32,
    hit: f32,
}

// Blood that gathers under `s` at `x` and lets go of drops, which land at `floor_y`.
fn drip(p: vec2f, s: Surface, x: f32, floor_y: f32, at: vec3f) -> Drip {
    // The latest drop to let go, and how long ago; negative while the first one gathers.
    let drop = step(at.y, fx.time) + step(at.z, fx.time);
    let t = fx.time - select(select(at.x, at.y, drop > 0.5), at.z, drop > 1.5);
    // It takes most of the blood with it, and more gathers for the next one.
    var full = smoothstep(0.0, at.x, fx.time);
    if (t >= 0.0) {
        let next = select(at.y - at.x, at.z - at.y, drop > 0.5);
        full = 0.4 + 0.6 * smoothstep(0.2, next, t);
        if (drop > 1.5) {
            full = 0.4 * (1.0 - smoothstep(0.0, 2.5, t));
        }
    }
    var cover = hang(p, s, x, full, 1.0);
    let fall = t / FALL;
    if (t >= 0.0 && fall < 1.0) {
        let from_y = s.max.y + 6.5;
        let falling = vec2f(x, from_y + max(floor_y - from_y, 1.0) * fall * fall);
        cover = max(cover, ink(drop_distance(p, falling, 4.7, 1.0 + fall * 0.9)));
    }
    // Until this drop lands, the one before is the latest.
    let landed = select(drop, drop - 1.0, t < FALL);
    let let_go_at = select(select(at.x, at.y, landed > 0.5), at.z, landed > 1.5);
    return Drip(cover, landed, fx.time - let_go_at - FALL);
}

fn from_the_quota(p: vec2f) -> f32 {
    let chart = find_surface(QUOTA, true);
    let bar = find_surface(STATUS_BAR, false);
    let box = find_surface(MESSAGE_BOX, false);
    let boxed = box.kind > 0.0;
    var x = mix(chart.min.x + 26.0, chart.max.x - 26.0, hash21(vec2f(fx.cycle, FROM_QUOTA)));
    if (boxed) {
        x = clamp(x, box.min.x + 20.0, box.max.x - 20.0);
    }
    let floor_y = select(bar.min.y, box.min.y, boxed);
    let at = let_go(FROM_QUOTA);
    let blood = drip(p, chart, x, floor_y, at);
    if (blood.landed < 0.0) {
        return blood.cover;
    }
    if (!boxed) {
        return max(blood.cover, impact(p, bar, x, blood.hit, 1.3, fx.cycle * 3.0 + blood.landed));
    }
    let splashing = impact(p, box, x, blood.hit, 1.7, fx.cycle * 3.0 + blood.landed);
    // Each drop adds to the puddle, which wobbles; the last one makes it too heavy to stay.
    let wobble = 1.0 + 0.16 * cos(blood.hit * 13.0) * exp(-blood.hit * 3.5);
    let full = (blood.landed + smoothstep(0.0, 0.35, blood.hit)) / DROPS * wobble;
    let loose = fx.time - (at.z + FALL + REST);
    return max(max(blood.cover, splashing), puddle(p, box, x, full, loose, 7.5, 1.2));
}

fn from_the_session(p: vec2f) -> f32 {
    let row = find_surface(SESSION, true);
    let bar = find_surface(STATUS_BAR, false);
    if (row.kind == 0.0) {
        return 0.0;
    }
    let x = mix(row.min.x + 40.0, row.max.x - 40.0, hash21(vec2f(fx.cycle, FROM_SESSION)));
    let blood = drip(p, row, x, bar.min.y, let_go(FROM_SESSION));
    if (blood.landed < 0.0) {
        return blood.cover;
    }
    return max(blood.cover, impact(p, bar, x, blood.hit, 1.3, fx.cycle * 3.0 + blood.landed));
}

// ----- the heart and its veins, behind the whole app -----

// A slow, soft heartbeat: two swells, then rest. `t` in seconds.
fn beat(t: f32) -> f32 {
    let x = fract(t / 1.8);
    let a = (x - 0.16) / 0.09;
    let b = (x - 0.40) / 0.11;
    return exp(-a * a) + 0.55 * exp(-b * b);
}

fn ellipse(p: vec2f, at: vec2f, r: vec2f, turn: f32) -> f32 {
    let q = p - at;
    let c = cos(turn);
    let s = sin(turn);
    let k = length(vec2f(c * q.x + s * q.y, c * q.y - s * q.x) / r);
    return (k - 1.0) * min(r.x, r.y);
}

fn tube(p: vec2f, a: vec2f, b: vec2f, ra: f32, rb: f32) -> f32 {
    let ab = b - a;
    let h = clamp(dot(p - a, ab) / dot(ab, ab), 0.0, 1.0);
    return length(p - a - ab * h) - mix(ra, rb, h);
}

fn join(a: f32, b: f32, k: f32) -> f32 {
    let h = clamp(0.5 + 0.5 * (b - a) / k, 0.0, 1.0);
    return mix(b, a, h) - k * h * (1.0 - h);
}

// Distance to the heart, about 1 in radius: chambers, and the vessels that leave it as veins.
fn organ(q: vec2f) -> f32 {
    var d = ellipse(q, vec2f(0.08, 0.26), vec2f(0.60, 0.78), -0.45);
    d = join(d, ellipse(q, vec2f(-0.36, 0.0), vec2f(0.38, 0.46), 0.3), 0.18);
    d = join(d, ellipse(q, vec2f(0.38, -0.16), vec2f(0.34, 0.27), 0.2), 0.14);
    d = join(d, tube(q, vec2f(-0.04, -0.30), vec2f(0.06, -0.80), 0.24, 0.17), 0.14);
    d = join(d, tube(q, vec2f(0.06, -0.80), vec2f(0.50, -1.10), 0.17, 0.03), 0.16);
    d = join(d, tube(q, vec2f(-0.38, -0.25), vec2f(-0.48, -1.10), 0.17, 0.03), 0.14);
    d = join(d, tube(q, vec2f(0.40, -0.22), vec2f(1.30, -0.51), 0.19, 0.02), 0.14);
    d = join(d, tube(q, vec2f(0.40, 0.10), vec2f(1.05, 0.15), 0.12, 0.02), 0.12);
    d = join(d, tube(q, vec2f(0.36, 0.40), vec2f(1.25, 0.65), 0.17, 0.02), 0.16);
    d = join(d, tube(q, vec2f(-0.50, -0.20), vec2f(-1.05, -0.52), 0.14, 0.02), 0.14);
    d = join(d, tube(q, vec2f(-0.40, 0.18), vec2f(-1.15, 0.47), 0.17, 0.02), 0.16);
    return join(d, tube(q, vec2f(0.28, 0.66), vec2f(0.44, 1.20), 0.18, 0.02), 0.16);
}

// How much of a line there is where `k` is 0, that fades by `width`.
fn line(k: f32, width: f32) -> f32 {
    return 1.0 - smoothstep(width * 0.35, width, k);
}

// The heart's surface at `q`, `d` from its edge: how bright it is. `px` is the size of a pixel and
// `core` how near the middle it is, where all of it is thicker and denser.
fn tissue(q: vec2f, d: f32, px: f32, core: f32) -> f32 {
    let warp = vec2f(noise(q * 3.1 + 3.0), noise(q * 3.1 + 17.0)) - 0.5;
    // Membranes folded over each other: a wide lit band, then a sheet that falls into the dark.
    let f = dot(q, vec2f(0.95, 1.25)) + 1.9 * (noise(q * 1.45 + 7.0) - 0.5) + 0.22 * warp.x + 0.35;
    let s = fract(f);
    let across = dot(q, vec2f(1.0, -0.4)) + warp.y * 0.22;
    let strand = noise(vec2f(across * 9.0, s * 80.0 + warp.x * 6.0));
    let band = smoothstep(0.0, 0.035, s) * exp(-max(s - 0.12, 0.0) * 11.0);
    let sheet = exp(-s * 2.6);
    // Webs, each finer than the one before and clinging to it, so it frames round holes. Their
    // threads bend, as nothing alive is straight.
    let curl = vec2f(noise(q * 12.0 + 5.0), noise(q * 12.0 + 23.0)) - 0.5;
    let w = q + warp * 0.26 + curl * 0.05;
    let thick = 0.80 + 0.35 * core + 0.55 * exp(-s * 6.0);
    let k1 = cells(w * 9.0);
    let k2 = cells(w * 21.0 + 7.0);
    let k3 = cells(w * 44.0 + curl);
    let near1 = 1.0 - smoothstep(0.22, 0.62 + 0.45 * core, k1);
    let near2 = 1.0 - smoothstep(0.30, 0.75 + 0.45 * core, k2);
    let seen = 1.0 - smoothstep(0.25, 0.6, px * 44.0);
    let web1 = line(k1, 0.13 * thick);
    let web2 = line(k2, 0.19 * thick) * (0.55 + 0.45 * near1);
    // The finest net closes up towards the middle.
    let close = max(core, (0.35 + 0.65 * near2) * (0.40 + 0.60 * near1));
    let web3 = line(k3, 0.27 * thick) * close * seen;
    let web = max(web1, max(0.92 * web2, 0.86 * web3));
    // Dust of ink in the shadows, thinner towards the middle of a hole.
    let dust = 0.10 + (0.12 + 0.16 * core) * near1 + 0.10 * near2 + 0.22 * sheet;
    let fold = band * (0.72 + 0.36 * strand);
    let rim = exp(d * 17.0) * (0.70 + 0.3 * warp.x + 0.2 * strand);
    return max(max(fold, rim), max(web * (0.78 + 0.32 * core), dust));
}

// What grows out of the heart: tendrils that fork, with a bead here and there.
fn tendrils(q: vec2f, d: f32, px: f32) -> f32 {
    // The seam of the angle is under the vein that leaves to the lower left.
    let turned = vec2f(-0.926 * q.x + 0.378 * q.y, -0.378 * q.x - 0.926 * q.y);
    let angle = atan2(-turned.y, -turned.x);
    let bend = noise(q * 4.0 + 60.0) - 0.5;
    let k = cells(vec2f(angle * 13.0 + bend * 1.6, length(q) * 2.6 + bend * 0.4));
    let reach = 0.12 + 0.30 * noise(q * 2.2 + 80.0);
    let thin = clamp(1.0 - d / reach, 0.0, 1.0);
    return line(k, max(0.02 + 0.09 * thin, px * 20.0)) * smoothstep(0.0, 0.5, thin) * 0.75;
}

// Droplets that float all over the app, `size` heart radii apart at most: each column rises at a
// speed of its own and each droplet wanders in it, so no two move together.
fn droplets(o: vec2f, px: f32, t: f32, size: f32, seed: f32) -> f32 {
    let across = o.x / size + seed;
    let lane = hash21(vec2f(floor(across), seed));
    let p = vec2f(across, o.y / size + lane * 17.0 + t * (0.015 + 0.05 * lane));
    let cell = floor(p);
    let a = hash21(cell + seed);
    // In loose groups, with empty water between them.
    if (fract(a * 91.7) > 0.12 + 0.75 * hash21(floor(cell / 3.0) + seed)) {
        return 0.0;
    }
    let b = fract(a * 577.3);
    let big = fract(a * 233.9);
    let radius = max(0.014 + 0.085 * big * big * big, 1.2 * px / size);
    let still = fract(p) - 0.24 - 0.52 * vec2f(a, b);
    if (dot(still, still) > (radius * 1.3 + 0.13) * (radius * 1.3 + 0.13)) {
        return 0.0;
    }
    let wander = vec2f(sin(t * (0.25 + 0.5 * a) + b * 40.0), cos(t * (0.2 + 0.4 * b) + a * 40.0));
    let away = still - 0.09 * wander;
    let k = length(away) / radius;
    let shine = length(away / radius + vec2f(0.35, 0.40));
    let lit = 0.40 + 0.40 * k * k + 0.55 * exp(-shine * shine * 7.0);
    return (1.0 - smoothstep(0.80, 1.0 + px / (size * radius), k)) * lit;
}

// The nearer of two veins: how many of its widths away it is, that width, and how far
// along it the heart is.
fn nearer(best: vec3f, d: f32, width: f32, along: f32) -> vec3f {
    let w = 1.35 * width * (1.0 - 0.55 * smoothstep(0.0, 2000.0, along));
    let k = d / w;
    return select(best, vec3f(k, w, along), abs(k) < abs(best.x));
}

fn lit_vein(v: vec3f, t: f32) -> f32 {
    if (abs(v.x) > 3.0) {
        return 0.0;
    }
    // The beat travels along it, and swells it as it passes.
    let pulse = beat(t - v.z / 620.0);
    let w = max(v.y * (1.0 + 0.55 * pulse), 0.4);
    let k = v.x * v.y / w;
    let body = 1.0 - smoothstep(0.75, 1.0 + 0.8 / w, abs(k));
    if (body <= 0.0) {
        return 0.0;
    }
    // Round: lit along its upper side, dark in the middle, in a net that wraps around it.
    let lit = 0.24 + 0.42 * k * k + 0.26 * exp(-(k + 0.45) * (k + 0.45) * 14.0);
    let round = asin(clamp(k, -1.0, 1.0)) * w;
    let bend = noise(vec2f(v.z * 0.05, k * 2.0)) - 0.5;
    let net = line(cells(vec2f(v.z * 0.17 + bend, round * 0.30 + bend)), 0.28);
    // All of it is strongest where it leaves the heart.
    let root = exp(-v.z / 420.0);
    return body * (lit + net * (0.40 + 0.55 * root)) * (0.70 + 0.55 * pulse) * (0.85 + 0.55 * root);
}

fn wave(x: f32, a: f32, b: f32) -> f32 {
    return sin(x * 0.0061 + a) * 34.0 + sin(x * 0.0137 + b) * 13.0;
}

// `at` is where the pixel is from the heart, whose size is 1, and `reach` how far the app goes
// on its right: the veins stretch to cross all of it, whatever the window. `tall` is how far
// it goes down.
fn veins(at: vec2f, reach: f32, tall: f32, t: f32) -> f32 {
    let r = 240.0;
    let along = stretch(at.x, reach, 6.0);
    // They spread to the top and bottom of the app as they go.
    let spread = 1.0 + max(tall / 1.7 - 1.0, 0.0) * smoothstep(1.1, 3.4, along);
    let q = r * vec2f(along, at.y / spread);
    let x = q.x;
    let far = abs(x);
    var v = vec3f(9.0, 1.0, 0.0);
    if (x > 0.0) {
        let grow = smoothstep(1.1 * r, 1.1 * r + 320.0, x);
        let a = -0.32 * r - x * 0.15 + wave(x, 0.4, 1.9) * grow;
        if (x > r) {
            v = nearer(v, (q.y - a) * 0.96, 8.0, far);
        }
        let b = 0.10 * r + x * 0.05 + wave(x, 2.6, 0.3) * grow;
        if (x > 0.8 * r) {
            v = nearer(v, (q.y - b) * 0.96, 6.5, far);
        }
        let e = 0.39 * r + x * 0.21 + wave(x, 4.4, 3.1) * grow;
        if (x > r) {
            v = nearer(v, (q.y - e) * 0.94, 7.5, far);
        }
        // Branches.
        let f1 = max(x - 1.5 * r, 0.0);
        if (f1 > 0.1) {
            v = nearer(v, (q.y - a - f1 * 0.40 - 9.0 * sin(f1 * 0.021)) * 0.9, 3.6, far);
        }
        let f2 = max(x - 2.1 * r, 0.0);
        if (f2 > 0.1) {
            v = nearer(v, (q.y - b + f2 * 0.36 + 11.0 * sin(f2 * 0.017)) * 0.9, 3.2, far);
        }
        let f3 = max(x - 1.7 * r, 0.0);
        if (f3 > 0.1) {
            v = nearer(v, (q.y - e + f3 * 0.30 + 8.0 * sin(f3 * 0.024)) * 0.93, 3.0, far);
        }
        let f4 = max(x - 1.3 * r, 0.0);
        if (f4 > 0.1) {
            v = nearer(v, (q.y - e - f4 * 0.45 - 12.0 * sin(f4 * 0.015)) * 0.88, 3.4, far);
        }
        let f5 = max(x - 2.6 * r, 0.0);
        if (f5 > 0.1) {
            v = nearer(v, (q.y - a + f5 * 0.33 + 8.0 * sin(f5 * 0.02)) * 0.92, 2.6, far);
        }
    } else {
        let grow = 0.6 * smoothstep(r, r + 200.0, far);
        let a = -0.19 * r - far * 0.31 + wave(x, 1.1, 0.2) * grow;
        if (far > 0.85 * r) {
            v = nearer(v, (q.y - a) * 0.93, 5.0, far);
        }
        let b = 0.02 * r + far * 0.39 + wave(x, 3.0, 2.0) * grow;
        if (far > 0.95 * r) {
            v = nearer(v, (q.y - b) * 0.9, 5.5, far);
        }
    }
    v.x *= spread;
    // Those that leave upward and downward.
    let y = r * at.y;
    let up = max(-y - 0.95 * r, 0.0);
    let down = max(y - 0.95 * r, 0.0);
    let above = min(
        abs(x - 0.36 * r - up * 0.42 + 16.0 * sin(up * 0.018)) * 0.9,
        abs(x + 0.46 * r + up * 0.20 - 14.0 * sin(up * 0.02)) * 0.96,
    );
    if (up > 0.1) {
            v = nearer(v, above, 5.0, up + r);
        }
    let below = abs(x - 0.38 * r - down * 0.30 + 14.0 * sin(down * 0.02));
    if (down > 0.1) {
        v = nearer(v, below * 0.95, 5.0, down + r);
        // Leaves it for the lower left corner, and splits on the way.
        let corner = 0.38 * r - down * 0.72 + 20.0 * sin(down * 0.015);
        v = nearer(v, (x - corner) * 0.81, 4.6, down + r);
        let twig = max(down - 0.7 * r, 0.0);
        if (twig > 0.1) {
            v = nearer(v, (x - corner - twig * 0.50 - 10.0 * sin(twig * 0.021)) * 0.95, 2.8, down + r);
        }
    }
    // Two that drop from the vein on the lower left.
    let drop = max(y - 0.50 * r, 0.0);
    if (drop > 0.1 && x < 0.0) {
        let first = -1.22 * r - drop * 0.22 + 18.0 * sin(drop * 0.016);
        v = nearer(v, (x - first) * 0.96, 4.2, drop + r);
        let second = max(drop - 0.45 * r, 0.0);
        if (second > 0.1) {
            v = nearer(v, (x - first + second * 0.62 - 12.0 * sin(second * 0.019)) * 0.85, 2.8, drop + r);
        }
    }
    return lit_vein(v, t);
}

// Moves `o` as something soft that floats in water: it rises, sinks and tilts, slowly and never
// twice the same, and ripples run out through it, wider the further from its middle.
fn afloat(o: vec2f, t: f32) -> vec2f {
    // The veins hang from it: the further along, the less they follow.
    let hold = exp(-dot(o, o) * 0.10);
    let rise = vec2f(
        0.08 * sin(t * 0.47) + 0.04 * sin(t * 0.83 + 1.0),
        0.13 * sin(t * 0.62 + 0.6) + 0.05 * sin(t * 1.07),
    );
    let tilt = (0.09 * sin(t * 0.39 + 2.0) + 0.04 * sin(t * 0.71)) * hold;
    let p = o - rise * hold;
    let q = vec2f(p.x * cos(tilt) + p.y * sin(tilt), p.y * cos(tilt) - p.x * sin(tilt));
    let far = length(q);
    let loose = 0.025 + 0.075 * smoothstep(0.3, 1.7, far);
    let ripple = vec2f(sin(q.y * 2.3 - t * 0.9), sin(q.x * 1.9 - t * 1.15 + 1.0));
    let sway = vec2f(noise(q * 1.3 + vec2f(t * 0.17, 4.0)), noise(q * 1.3 + vec2f(9.0, t * 0.15))) - 0.5;
    return q + ripple * loose + sway * 0.26;
}

fn behind_the_app(p: vec2f) -> vec4f {
    let app = fx.host;
    let side = find_surface(SIDEBAR, true);
    // Between the sidebar and the windows, halfway down.
    let edge = select(mix(app.min.x, app.max.x, 0.22), side.max.x, side.kind > 0.0);
    let place = fit(p, vec2f(edge, (app.min.y + app.max.y) * 0.5), vec2f(0.22, 0.0), 0.16);
    let t = fx.time;

    let o = place.p;
    let px = 1.0 / (place.size * fx.pixels_per_point);
    var q = afloat(o, t);
    var light = 0.0;
    var d = 1.0;
    let near = 1.0 - smoothstep(1.1, 1.75, length(q));
    if (near > 0.0) {
        q += (vec2f(noise(o * 2.6 + 21.0), noise(o * 2.6 + 33.0)) - 0.5) * 0.15 * near;
        // It tightens from the top down as it beats.
        let beating = q * (1.0 + 0.05 * beat(t + 0.12 - (q.y + 1.0) * 0.07));
        d = organ(beating);
        if (d < 0.0) {
            light = tissue(beating, d, px, exp(-dot(q, q) * 1.7)) * (0.86 + 0.2 * beat(t));
        } else {
            light = exp(-d * 60.0) * 0.7;
            if (d < 0.42) {
                light = max(light, tendrils(beating, d, px));
            }
        }
    }
    if (d > 0.0) {
        light = max(light, veins(q, place.after.x, place.after.y, t) * 0.85);
        // Some near and large, more of them far and small.
        light = max(light, 0.95 * droplets(o, px, t, 0.62, 3.0));
        light = max(light, 0.70 * droplets(o + 0.31, px, t * 0.7, 0.34, 11.0));
    }
    // The red is strongest at the middle of the heart.
    let core = exp(-dot(q, q) * 1.7);
    light *= 0.88 + 0.55 * core;
    // Drawn with countless dots of ink, about a point wide.
    let fine = min(fx.pixels_per_point, 1.5);
    let grain = hash21(floor(p * fine) + 0.5);
    let dots = smoothstep(grain - 0.12, grain + 0.12, light * 1.04);
    let drawn = clamp(light * mix(0.30, 1.10, dots), 0.0, 1.0);
    // Its heat glows through the holes, more with every beat.
    let heat = exp(-dot(q, q) * 3.2) * (0.80 + 0.35 * beat(t));
    let shade = max(drawn, 0.20 * heat);
    let blood = fx.accent.rgb;
    let hot = mix(blood * 1.12, vec3f(1.0, 0.21, 0.27), clamp(heat, 0.0, 1.0) * drawn);
    return vec4f(mix(blood * 0.62, hot, max(drawn, 0.35 * heat)), shade * mix(0.56, 0.85, clamp(core * 1.5, 0.0, 1.0)));
}

fn effect(p: vec2f) -> vec4f {
    let color = fx.accent.rgb * 0.82;
    if (fx.host.kind == BACKGROUND) {
        return behind_the_app(p);
    } else if (fx.host.kind == SIDEBAR) {
        return vec4f(color, from_the_session(p));
    } else {
        return vec4f(color, from_the_quota(p));
    }
}
