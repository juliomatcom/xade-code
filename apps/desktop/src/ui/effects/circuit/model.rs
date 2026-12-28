//! The computer of the Circuit theme, part by part, for the picture `bake_the_board` makes of it.
//! Units are those of `scene.wgsl`: x goes right, y away from the viewer and z up from the board.

use std::fmt::Write as _;

/// How a part's surface looks: its color, how rough it is and whether it is metal.
#[derive(Clone, Copy)]
pub struct Look {
    color: [f32; 3],
    rough: f32,
    metal: f32,
    grain: Grain,
}

/// Fine structure over a look, as numbered in `bake.wgsl`.
#[derive(Clone, Copy)]
enum Grain {
    Plain = 0,
    Board = 1,
    BrushedX = 2,
    BrushedY = 3,
    Decal = 4,
    Spun = 5,
    Cast = 6,
}

/// Parts the live picture draws over or lights, as numbered in `bake.wgsl`.
#[derive(Clone, Copy, PartialEq)]
enum Role {
    Still = 0,
    Cores = 1,
    MemoryVessel = 2,
    CardVessel = 3,
    CardGlow = 4,
    Rotor = 5,
}

const fn look(color: [f32; 3], rough: f32, metal: f32, grain: Grain) -> Look {
    Look {
        color,
        rough,
        metal,
        grain,
    }
}

const BOARD: Look = look([0.002, 0.022, 0.0095], 0.4, 0.0, Grain::Board);
const STEEL: Look = look([0.068, 0.067, 0.064], 0.36, 1.0, Grain::BrushedX);
const SILVER: Look = look([0.066, 0.066, 0.065], 0.42, 1.0, Grain::Cast);
const SPREADER: Look = look([0.071, 0.067, 0.061], 0.36, 1.0, Grain::BrushedY);
const SPUN: Look = look([0.089, 0.088, 0.085], 0.25, 1.0, Grain::Spun);
const SCREW: Look = look([0.075, 0.074, 0.071], 0.3, 1.0, Grain::Spun);
const GUNMETAL: Look = look([0.068, 0.072, 0.076], 0.38, 1.0, Grain::BrushedX);
const FIN: Look = look([0.140, 0.140, 0.147], 0.3, 1.0, Grain::Plain);
const GREEN: Look = look([0.014, 0.088, 0.036], 0.42, 1.0, Grain::BrushedX);
const PLASTIC: Look = look([0.012, 0.012, 0.013], 0.42, 0.0, Grain::Cast);
const PALE: Look = look([0.116, 0.113, 0.102], 0.45, 0.0, Grain::Cast);
const RESIN: Look = look([0.017, 0.017, 0.018], 0.36, 0.0, Grain::Cast);
const FERRITE: Look = look([0.095, 0.097, 0.10], 0.5, 0.0, Grain::Cast);
const TIN: Look = look([0.158, 0.156, 0.149], 0.32, 1.0, Grain::Plain);
const DULL_TIN: Look = look([0.17, 0.168, 0.16], 0.45, 1.0, Grain::Plain);
const GOLD: Look = look([0.216, 0.143, 0.054], 0.3, 1.0, Grain::Plain);
const BRONZE: Look = look([0.076, 0.059, 0.042], 0.3, 1.0, Grain::Plain);
const CERAMIC: Look = look([0.08, 0.055, 0.034], 0.45, 0.0, Grain::Plain);
const PACKAGE: Look = look([0.008, 0.05, 0.055], 0.35, 0.0, Grain::Plain);
const VOID: Look = look([0.002, 0.002, 0.002], 0.7, 0.0, Grain::Plain);

#[derive(Clone, Copy)]
enum Form {
    Block = 0,
    /// A cylinder along its own z: radius, inner radius, half its length.
    Round = 1,
    /// A block with a round hole along its own z.
    Drilled = 2,
}

#[derive(Clone, Copy)]
pub struct Part {
    at: [f32; 3],
    half: [f32; 3],
    form: Form,
    turn: [f32; 4],
    look: Look,
    role: Role,
    /// How far its edges are rounded off.
    round: f32,
    /// Its place on the sheet of prints, or the radius of its hole.
    print: [f32; 4],
}

const UPRIGHT: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
const HALF: f32 = std::f32::consts::FRAC_1_SQRT_2;
/// Turned to face the viewer: its own z looks along -y.
const FACING: [f32; 4] = [HALF, 0.0, 0.0, HALF];
/// Its own z looks along x.
const ALONG_X: [f32; 4] = [0.0, HALF, 0.0, HALF];

fn about_z(degrees: f32) -> [f32; 4] {
    let (sin, cos) = (degrees.to_radians() * 0.5).sin_cos();
    [0.0, 0.0, sin, cos]
}

impl Part {
    fn turned(mut self, turn: [f32; 4]) -> Self {
        self.turn = turn;
        self
    }
    fn role(mut self, role: Role) -> Self {
        self.role = role;
        self
    }
    fn rounded(mut self, round: f32) -> Self {
        self.round = round;
        self
    }
    fn printed(mut self, print: [f32; 4]) -> Self {
        self.print = print;
        self.look.grain = Grain::Decal;
        self
    }

    /// The box around it.
    fn bounds(&self) -> [[f32; 3]; 2] {
        let half = match self.form {
            Form::Round => [self.half[0], self.half[0], self.half[2]],
            _ => self.half,
        };
        let [x, y, z, w] = self.turn;
        let rows = [
            [
                1.0 - 2.0 * (y * y + z * z),
                2.0 * (x * y - z * w),
                2.0 * (x * z + y * w),
            ],
            [
                2.0 * (x * y + z * w),
                1.0 - 2.0 * (x * x + z * z),
                2.0 * (y * z - x * w),
            ],
            [
                2.0 * (x * z - y * w),
                2.0 * (y * z + x * w),
                1.0 - 2.0 * (x * x + y * y),
            ],
        ];
        let reach = rows.map(|r| (0..3).map(|i| r[i].abs() * half[i]).sum::<f32>() + 1e-4);
        [
            std::array::from_fn(|i| self.at[i] - reach[i]),
            std::array::from_fn(|i| self.at[i] + reach[i]),
        ]
    }

    /// In the order of `Part` in `bake.wgsl`.
    fn floats(&self) -> [f32; 24] {
        let Look {
            color,
            rough,
            metal,
            grain,
        } = self.look;
        let [a, b, c] = self.at;
        let [d, e, f] = self.half;
        let [q, r, s, t] = self.turn;
        let [u, v, w, x] = self.print;
        [
            a,
            b,
            c,
            self.form as u8 as f32,
            d,
            e,
            f,
            self.round,
            q,
            r,
            s,
            t,
            color[0],
            color[1],
            color[2],
            rough,
            metal,
            grain as u8 as f32,
            self.role as u8 as f32,
            0.0,
            u,
            v,
            w,
            x,
        ]
    }
}

fn block(at: [f32; 3], half: [f32; 3], look: Look) -> Part {
    Part {
        at,
        half,
        form: Form::Block,
        turn: UPRIGHT,
        look,
        role: Role::Still,
        round: 0.02,
        print: [0.0; 4],
    }
}

/// Standing on `at`, not around it.
fn stand([x, y, z]: [f32; 3], [w, d, h]: [f32; 3], look: Look) -> Part {
    block([x, y, z + h * 0.5], [w * 0.5, d * 0.5, h * 0.5], look)
}

/// A pipe when `inner` is not 0.
fn round(at: [f32; 3], radius: f32, inner: f32, half: f32, look: Look) -> Part {
    Part {
        form: Form::Round,
        ..block(at, [radius, inner, half], look)
    }
}

/// Steady random numbers from 0 to 1.
struct Chance(u64);

impl Chance {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut x = self.0;
        x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((x ^ (x >> 31)) >> 40) as f32 / (1u32 << 24) as f32
    }
    fn within(&mut self, low: f32, high: f32) -> f32 {
        low + (high - low) * self.next()
    }
}

/// The sheet with everything printed: the board's own top, then the prints on parts below it.
pub const SHEET: u32 = 4096;
const LEFT: f32 = -9.6;
const RIGHT: f32 = 6.8;
const TOP: f32 = 7.2;
const BOTTOM: f32 = -6.5;
const DOTS: f32 = SHEET as f32 / (RIGHT - LEFT);
const PRINT_DOTS: f32 = 190.0;

pub struct Model {
    parts: Vec<Part>,
    /// What is printed on the board and on parts, as SVG.
    prints: String,
    shelf: [f32; 3],
    taken: Vec<[f32; 4]>,
    chance: Chance,
    names: u32,
}

const CPU: [f32; 2] = [0.9, 4.2];
const CARD: [f32; 3] = [0.9, -4.7, 1.4];
/// The fans' distance from the middle of the card, and the hole each sits in.
const FAN: f32 = 2.9;
const FAN_HOLE: f32 = 0.96;

impl Model {
    pub fn new() -> Self {
        let mut model = Self {
            parts: Vec::new(),
            prints: String::new(),
            shelf: [4.0, (TOP - BOTTOM) * DOTS + 8.0, 0.0],
            taken: Vec::new(),
            chance: Chance(7),
            names: 1,
        };
        model.board();
        model.processor();
        model.cooling();
        model.memory();
        model.card();
        model.ports();
        model.slots();
        model.connectors();
        model.chips();
        model.server();
        model.small_parts();
        model.traces();
        model
    }

    fn add(&mut self, part: Part) {
        self.parts.push(part);
    }

    fn take(&mut self, x: f32, y: f32, w: f32, d: f32) {
        self.taken
            .push([x - w * 0.5, y - d * 0.5, x + w * 0.5, y + d * 0.5]);
    }

    fn is_free(&self, x: f32, y: f32, w: f32, d: f32) -> bool {
        let own = [x - w * 0.5, y - d * 0.5, x + w * 0.5, y + d * 0.5];
        own[0] > LEFT + 0.12
            && own[2] < RIGHT - 0.12
            && own[1] > BOTTOM + 0.12
            && own[3] < TOP - 0.12
            && !self
                .taken
                .iter()
                .any(|t| own[0] < t[2] && own[2] > t[0] && own[1] < t[3] && own[3] > t[1])
    }

    /// Reserves a `w` by `d` print, drawn with `inside` in units from its top left corner. Green is
    /// ink, red a dark opening and blue glows.
    fn print(&mut self, w: f32, d: f32, inside: &str) -> [f32; 4] {
        let (wide, high) = (w * PRINT_DOTS, d * PRINT_DOTS);
        if self.shelf[0] + wide > SHEET as f32 - 4.0 {
            self.shelf = [4.0, self.shelf[1] + self.shelf[2] + 6.0, 0.0];
        }
        let [x, y, tall] = self.shelf;
        assert!(y + high < SHEET as f32, "no room for more prints");
        self.shelf = [x + wide + 6.0, y, tall.max(high)];
        let _ = write!(
            self.prints,
            r#"<svg x="{x}" y="{y}" width="{wide}" height="{high}" viewBox="0 0 {w} {d}">{inside}</svg>"#
        );
        let side = SHEET as f32;
        [x / side, y / side, (x + wide) / side, (y + high) / side]
    }

    /// Lines of text, centered on a `w` by `d` print.
    fn label(&mut self, w: f32, d: f32, size: f32, lines: &[&str]) -> [f32; 4] {
        let mut inside = String::new();
        let first = d * 0.5 - size * 1.25 * (lines.len() as f32 - 1.0) * 0.5 + size * 0.35;
        for (n, line) in lines.iter().enumerate() {
            let y = first + n as f32 * size * 1.25;
            inside += &text(w * 0.5, y, size, "#00b000", line);
        }
        self.print(w, d, &inside)
    }

    /// Prints on the board itself, at `x` and `y` of the scene.
    fn silk(&mut self, x: f32, y: f32, size: f32, words: &str) {
        let (x, y) = on_board(x, y);
        self.prints += &text(x, y, size * DOTS, "#00a000", words);
    }

    fn silk_box(&mut self, x: f32, y: f32, w: f32, d: f32) {
        let (left, top) = on_board(x - w * 0.5, y + d * 0.5);
        let (w, d) = (w * DOTS, d * DOTS);
        let _ = write!(
            self.prints,
            r##"<rect x="{left}" y="{top}" width="{w}" height="{d}" fill="none" stroke="#009000" stroke-width="3"/>"##
        );
    }

    fn pad(&mut self, x: f32, y: f32, radius: f32) {
        let (x, y) = on_board(x, y);
        let r = radius * DOTS;
        let _ = write!(
            self.prints,
            r##"<circle cx="{x}" cy="{y}" r="{r}" fill="#0000ff"/>"##
        );
    }

    fn name(&mut self, kind: char) -> String {
        self.names += 7;
        format!("{kind}{}", self.names % 973)
    }

    fn screw(&mut self, x: f32, y: f32, z: f32, radius: f32) {
        self.add(round([x, y, z], radius, 0.0, radius * 0.35, SCREW).rounded(radius * 0.25));
        let turn = about_z(self.chance.within(0.0, 90.0));
        for more in [0.0, 90.0] {
            let cross = [turn[2], turn[3]];
            let (sin, cos) = f32::to_radians(more * 0.5).sin_cos();
            let turn = [
                0.0,
                0.0,
                cross[0] * cos + cross[1] * sin,
                cross[1] * cos - cross[0] * sin,
            ];
            let top = z + radius * 0.35;
            let half = [radius * 0.55, radius * 0.11, 0.004];
            self.add(block([x, y, top], half, VOID).turned(turn).rounded(0.0));
        }
    }

    fn board(&mut self) {
        let middle = [(LEFT + RIGHT) * 0.5, (TOP + BOTTOM) * 0.5, -0.1];
        let half = [(RIGHT - LEFT) * 0.5, (TOP - BOTTOM) * 0.5, 0.1];
        self.add(block(middle, half, BOARD).rounded(0.03));
        let holes = [
            (-9.15, 6.75),
            (-4.6, 6.75),
            (6.38, 6.8),
            (-9.15, -6.05),
            (-4.6, -6.05),
            (6.38, -6.1),
            (-4.5, 0.4),
        ];
        for (x, y) in holes {
            self.pad(x, y, 0.27);
            self.take(x, y, 0.62, 0.62);
            for n in 0..8 {
                let (sin, cos) = (n as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
                self.add(round(
                    [x + 0.21 * cos, y + 0.21 * sin, 0.0],
                    0.02,
                    0.0,
                    0.004,
                    VOID,
                ));
            }
            self.screw(x, y, 0.05, 0.15);
        }
        // The ways of the live lines stay clear.
        for [x0, y0, x1, y1] in [
            [-5.4, 3.2, -0.6, 4.0],
            [-3.75, 1.45, 0.45, 2.5],
            [-3.75, -4.4, -2.7, 2.5],
            [2.4, 3.35, 6.75, 4.5],
            [5.35, 1.7, 6.75, 5.1],
        ] {
            self.taken.push([x0, y0, x1, y1]);
        }
        self.silk(-0.9, -2.72, 0.24, "XADE CIRCUIT");
        self.silk(1.3, -2.72, 0.13, "REV 1.0  MADE FOR AGENTS");
    }

    fn processor(&mut self) {
        let [x, y] = CPU;
        self.take(x, y, 3.35, 3.1);
        self.add(block([x, y, 0.1], [1.52, 1.5, 0.1], PLASTIC));
        // The package with its tiny parts, lit through the gaps between the cores.
        self.add(block([x, y, 0.27], [1.16, 1.16, 0.05], PACKAGE));
        for n in 0..17 {
            let along = -1.024 + 0.128 * n as f32;
            for side in [-1.0, 1.0] {
                let far = side * 1.11;
                let row = block([x + along, y + far, 0.33], [0.035, 0.018, 0.016], TIN);
                self.add(row.rounded(0.005));
                let column = block([x + far, y + along, 0.33], [0.018, 0.035, 0.016], TIN);
                self.add(column.rounded(0.005));
            }
        }
        self.add(block([x, y, 0.6], [1.05, 1.05, 0.25], VOID).role(Role::Cores));
        // The steel frame that holds it down.
        for side in [-1.0, 1.0] {
            let long = block([x, y + side * 1.33, 0.37], [1.49, 0.14, 0.035], STEEL);
            self.add(long.rounded(0.03));
            let lip = block([x, y + side * 1.195, 0.35], [1.2, 0.025, 0.055], STEEL);
            self.add(lip.rounded(0.02));
            let mut short = block([x + side * 1.34, y, 0.37], [0.15, 1.34, 0.034], STEEL);
            short.look.grain = Grain::BrushedY;
            self.add(short.rounded(0.03));
            let lip = block([x + side * 1.195, y, 0.35], [0.025, 1.18, 0.055], STEEL);
            self.add(lip);
            // Tabs over the edge of the package.
            for part in [-0.7, 0.7] {
                let tab = block([x + part, y + side * 1.5, 0.33], [0.2, 0.05, 0.03], STEEL);
                self.add(tab.rounded(0.02));
            }
            for end in [-1.0, 1.0] {
                let at = [x + end * 1.34, y + side * 1.33, 0.42];
                self.add(round(at, 0.125, 0.0, 0.03, SCREW).rounded(0.03));
                self.screw(at[0], at[1], 0.47, 0.085);
            }
        }
        let words = self.label(1.5, 0.16, 0.085, &["SOCKET X1  ▸  LGA 4096"]);
        self.add(block([x, y - 1.34, 0.408], [0.75, 0.08, 0.003], STEEL).printed(words));
        // The lever.
        let lever = |at, half, turn| round(at, 0.032, 0.0, half, STEEL).turned(turn);
        self.add(lever([x + 1.62, y - 0.05, 0.3], 1.3, FACING));
        self.add(lever([x + 1.54, y + 1.25, 0.3], 0.1, ALONG_X));
        self.add(lever([x + 1.69, y - 1.35, 0.3], 0.09, ALONG_X));
        self.add(lever([x + 1.76, y - 1.27, 0.3], 0.09, FACING));
        // What steadies its power: a row of coils and capacitors all around.
        for n in 0..10 {
            let at = x - 2.5 + 0.555 * n as f32;
            self.coil(at, 5.68, 0.42, "R15");
        }
        for n in 0..4 {
            self.capacitor(-1.22, 4.32 + 0.33 * n as f32, 0.14, 0.3);
            self.capacitor(-1.6, 4.32 + 0.33 * n as f32, 0.14, 0.3);
        }
        for n in 0..3 {
            self.capacitor(3.1, 4.65 + 0.33 * n as f32, 0.14, 0.3);
            self.capacitor(3.48, 4.65 + 0.33 * n as f32, 0.14, 0.3);
        }
        for n in 0..6 {
            self.capacitor(0.62 + 0.33 * n as f32, 2.13, 0.13, 0.26);
        }
        self.silk(x + 2.1, 2.6, 0.12, "CPU1");
    }

    fn coil(&mut self, x: f32, y: f32, side: f32, words: &str) {
        self.take(x, y, side + 0.08, side + 0.08);
        for end in [-1.0, 1.0] {
            let at = [x + end * side * 0.44, y, 0.0];
            self.add(stand(at, [side * 0.16, side * 0.5, 0.06], TIN));
        }
        self.add(stand([x, y, 0.02], [side, side * 0.92, 0.3], FERRITE).rounded(0.05));
        let print = self.label(side * 0.8, side * 0.5, side * 0.34, &[words]);
        let top = stand([x, y, 0.32], [side * 0.8, side * 0.5, 0.004], FERRITE);
        self.add(top.printed(print));
    }

    fn capacitor(&mut self, x: f32, y: f32, radius: f32, high: f32) {
        self.take(x, y, 2.0 * radius + 0.05, 2.0 * radius + 0.05);
        self.pad(x, y, radius * 1.1);
        self.add(stand(
            [x, y, 0.0],
            [radius * 2.1, radius * 2.1, 0.05],
            PLASTIC,
        ));
        self.add(round([x, y, 0.06 + high * 0.5], radius, 0.0, high * 0.5, BRONZE).rounded(0.035));
        let d = 2.0 * radius;
        let inside = format!(
            r##"<path d="M{a} {b} A{r} {r} 0 0 1 {c} {b} Z" fill="#c00000"/>"##,
            r = radius * 0.8,
            a = radius * 0.32,
            c = d - radius * 0.32,
            b = radius * 0.7,
        ) + &text(radius, radius * 1.5, radius * 0.5, "#900000", "A3");
        let print = self.print(d, d, &inside);
        let top = [x, y, 0.06 + high];
        self.add(round(top, radius * 0.86, 0.0, 0.004, BRONZE).printed(print));
    }

    /// Two finned blocks of green metal over the parts that feed the processor.
    fn cooling(&mut self) {
        let (x, y) = (0.9, 6.42);
        self.take(x, y, 5.9, 1.1);
        self.add(block([x, y, 0.16], [2.85, 0.5, 0.12], GREEN));
        for row in 0..6 {
            let at = y - 0.42 + 0.168 * row as f32;
            let high = 0.74 - 0.05 * (row as f32 - 2.5).abs();
            // Slanted grooves run over all of them.
            let shift = 0.17 * row as f32;
            let mut from = x - 2.85;
            for cut in [-0.75, -0.45, -0.15, 0.15].map(|c| x + c + shift) {
                self.fin(from, cut - 0.045, at, high);
                from = cut + 0.045;
            }
            self.fin(from, x + 2.85, at, high);
        }
        let (x, y) = (5.2, 6.1);
        self.take(x, y, 1.9, 1.35);
        self.add(block([x, y, 0.16], [0.82, 0.6, 0.12], GREEN));
        for n in 0..9 {
            let at = [x - 0.72 + 0.18 * n as f32, y, 0.45];
            let mut fin = block(at, [0.055, 0.6, 0.24], GREEN);
            fin.look.grain = Grain::BrushedY;
            self.add(fin.rounded(0.025));
        }
        // The one of the chipset.
        let (x, y) = (4.7, -1.5);
        self.take(x, y, 2.1, 2.1);
        self.add(block([x, y, 0.1], [1.0, 1.0, 0.1], GREEN));
        for row in 0..11 {
            let at = y - 0.9 + 0.18 * row as f32;
            let shift = 0.1 * row as f32;
            let mut from = x - 0.98;
            for cut in [-0.75, -0.55].map(|c| x + c + shift) {
                self.fin(from, cut - 0.035, at, 0.42);
                from = cut + 0.035;
            }
            self.fin(from, x + 0.98, at, 0.42);
        }
        self.screw(x + 0.86, y - 0.86, 0.45, 0.07);
        self.screw(x - 0.86, y + 0.86, 0.45, 0.07);
    }

    fn fin(&mut self, from: f32, to: f32, y: f32, high: f32) {
        let half = [(to - from) * 0.5, 0.056, high * 0.5];
        self.add(block([(from + to) * 0.5, y, high * 0.5 + 0.02], half, GREEN).rounded(0.03));
    }

    fn memory(&mut self) {
        let y = 0.6;
        for (n, x) in [-6.2_f32, -5.6].into_iter().enumerate() {
            self.take(x, y, 0.55, 7.9);
            // The slot, its latches and contacts.
            self.add(block([x, y, 0.14], [0.17, 3.62, 0.14], PLASTIC));
            self.add(block([x, y, 0.285], [0.05, 3.4, 0.012], GOLD));
            for end in [-1.0, 1.0] {
                let at = [x, y + end * 3.66, 0.3];
                self.add(block(at, [0.15, 0.16, 0.3], PLASTIC).rounded(0.04));
                let nose = [x, y + end * 3.56, 0.66];
                self.add(block(nose, [0.1, 0.2, 0.08], PLASTIC).rounded(0.04));
            }
            // The stick: its board between two plates, notched and ribbed.
            self.add(block([x, y, 0.72], [0.03, 3.38, 0.5], BOARD).rounded(0.0));
            for face in [-1.0, 1.0] {
                for (from, to, high) in [
                    (-3.38, -2.5, 1.18),
                    (-2.46, -1.1, 1.3),
                    (-1.06, 1.06, 1.24),
                    (1.1, 2.46, 1.3),
                    (2.5, 3.38, 1.18),
                ] {
                    let middle = [
                        x + face * 0.075,
                        y + (from + to) * 0.5,
                        0.36 + (high - 0.36) * 0.5,
                    ];
                    let half = [0.034, (to - from) * 0.5, (high - 0.36) * 0.5];
                    self.add(block(middle, half, SPREADER).rounded(0.02));
                    let ribs = ((to - from) / 0.17) as i32;
                    for rib in 0..ribs {
                        let along = y + from + 0.1 + 0.17 * rib as f32;
                        let at = [x + face * 0.115, along, 0.82];
                        self.add(block(at, [0.012, 0.045, 0.26], SPREADER).rounded(0.01));
                    }
                }
            }
            // The cradle of the vessel and the vessel.
            self.add(block([x, y, 1.36], [0.1, 3.2, 0.05], GUNMETAL));
            for end in [-1.0, 1.0] {
                let ring = |at: f32, radius, look| {
                    round([x, y + end * at, 1.6], radius, 0.0, 0.05, look).turned(FACING)
                };
                self.add(ring(3.2, 0.225, SPUN).rounded(0.02));
                self.add(ring(3.29, 0.19, GUNMETAL));
                self.add(ring(3.37, 0.215, SPUN).rounded(0.03));
                self.add(ring(3.45, 0.12, GOLD).rounded(0.02));
                let foot = block([x, y + end * 3.29, 1.42], [0.12, 0.13, 0.16], GUNMETAL);
                self.add(foot.rounded(0.03));
            }
            let vessel = round([x, y, 1.6], 0.19, 0.0, 3.15, VOID).turned(FACING);
            self.add(vessel.role(Role::MemoryVessel));
            let name = ["DDR5_A1", "DDR5_B1"][n];
            self.silk(x, -3.42, 0.11, name);
        }
    }

    fn card(&mut self) {
        let [x, _, z] = CARD;
        self.taken.push([-4.0, -5.6, 5.8, -3.75]);
        // Its board with the contacts in the slot.
        self.add(block([x, -4.33, 1.35], [4.35, 0.03, 1.0], BOARD).rounded(0.0));
        self.add(block([x - 0.6, -4.45, 0.15], [3.2, 0.2, 0.15], PLASTIC));
        self.add(block([x - 0.6, -4.62, 0.31], [3.1, 0.02, 0.05], GOLD));
        // The plate at its back.
        self.add(block([x, -4.19, z], [4.5, 0.035, 1.12], GUNMETAL).rounded(0.03));
        // A tight row of fins, with pipes through them.
        for n in 0..112 {
            let at = [x - 4.3 + 0.0775 * n as f32, -4.57, 1.42];
            self.add(block(at, [0.011, 0.24, 1.02], FIN).rounded(0.0));
        }
        for (y, height) in [(-4.45, 2.2), (-4.68, 2.12)] {
            let pipe = round(
                [x, y, height],
                0.055,
                0.0,
                4.36,
                look([0.72, 0.36, 0.2], 0.25, 1.0, Grain::Plain),
            );
            self.add(pipe.turned(ALONG_X));
        }
        // The front: a drilled silver plate for each fan and a dark panel between them.
        for side in [-1.0, 1.0] {
            let middle = x + side * FAN;
            let mut plate = block([middle, -5.03, z], [1.6, 1.12, 0.17], SILVER).turned(FACING);
            plate.form = Form::Drilled;
            plate.print[0] = FAN_HOLE;
            self.add(plate.rounded(0.05));
            let ring = |at: f32, radius, inner, half, look| {
                round([middle, at, z], radius, inner, half, look).turned(FACING)
            };
            self.add(ring(-5.205, 1.045, 0.985, 0.022, SPUN).rounded(0.015));
            self.add(ring(-5.215, 0.985, 0.955, 0.012, VOID).role(Role::CardGlow));
            self.add(ring(-4.84, FAN_HOLE, 0.0, 0.015, VOID));
            self.add(ring(-4.97, 0.925, 0.27, 0.015, VOID).role(Role::Rotor));
            self.add(ring(-5.05, 0.29, 0.0, 0.09, PLASTIC).rounded(0.02));
            self.add(ring(-5.135, 0.25, 0.0, 0.02, SPUN).rounded(0.02));
            self.add(ring(-5.15, 0.09, 0.0, 0.012, SPUN).rounded(0.01));
            for (dx, dz) in [(-1.4, 0.92), (1.4, 0.92), (-1.4, -0.92), (1.4, -0.92)] {
                let at = [middle + dx, -5.203, z + dz];
                self.add(
                    round(at, 0.085, 0.0, 0.012, SCREW)
                        .turned(FACING)
                        .rounded(0.012),
                );
                let hole = round([at[0], -5.215, at[2]], 0.035, 0.0, 0.004, VOID);
                self.add(hole.turned(FACING));
            }
        }
        let panel = block(
            [x, -5.02, z],
            [1.3, 1.12, 0.16],
            look([0.03, 0.03, 0.032], 0.4, 1.0, Grain::Cast),
        );
        self.add(panel.turned(FACING).rounded(0.05));
        // Slanted silver edges around the panel, and its name.
        for side in [-1.0, 1.0] {
            for up in [-1.0, 1.0] {
                let turn = about_z(-32.0 * side * up);
                // First turned in its own plane, then to the viewer.
                let [_, _, s, c] = turn;
                let turn = [HALF * c, -HALF * s, HALF * s, HALF * c];
                let at = [x + side * 1.06, -5.19, z + up * 0.86];
                self.add(
                    block(at, [0.32, 0.028, 0.018], SPUN)
                        .turned(turn)
                        .rounded(0.01),
                );
            }
            let at = [x, -5.19, z + side * 1.03];
            self.add(
                block(at, [0.8, 0.028, 0.018], STEEL)
                    .turned(FACING)
                    .rounded(0.01),
            );
        }
        let name = r##"<text x="1.1" y=".46" font-family="Helvetica Neue, Arial" font-weight="800" font-size=".44" letter-spacing=".1" text-anchor="middle" fill="#0000ff">XADE</text>"##;
        // SVG joins plain spaces into one, which would hide the gap between the words.
        let below = "L O C A L\u{a0}\u{a0}\u{a0}\u{a0}A I";
        let words = name.to_owned() + &text(1.1, 0.68, 0.12, "#00a000", below);
        let print = self.print(2.2, 0.8, &words);
        let sign = block(
            [x, -5.182, z + 0.05],
            [1.1, 0.4, 0.004],
            look([0.03, 0.03, 0.032], 0.4, 1.0, Grain::Decal),
        );
        self.add(sign.turned(FACING).printed(print).role(Role::CardGlow));
        // The rail along the top edge of the front.
        self.add(block([x, -5.09, 2.55], [4.5, 0.1, 0.035], SILVER).rounded(0.03));
        self.add(block([x, -4.2, 2.55], [4.5, 0.05, 0.03], SILVER).rounded(0.02));
        self.add(block([x, -5.06, 0.26], [4.5, 0.12, 0.03], SILVER).rounded(0.02));
        // Its bracket.
        let mut bracket = block([x - 4.62, -4.65, 1.4], [0.03, 0.62, 1.35], STEEL);
        bracket.look.grain = Grain::BrushedY;
        self.add(bracket.rounded(0.02));
        self.add(block([x - 4.8, -4.65, 2.74], [0.2, 0.5, 0.025], STEEL).rounded(0.02));
        self.add(round([x - 4.85, -4.65, 2.77], 0.08, 0.0, 0.01, VOID));
        // The vessel of its memory, held at both ends.
        let vessel = round([x - 0.6, CARD[1], 2.74], 0.22, 0.0, 3.45, VOID).turned(ALONG_X);
        self.add(vessel.role(Role::CardVessel));
        for (end, at) in [(-1.0, x - 4.1), (1.0, x + 2.9)] {
            let ring = |away: f32, radius, look| {
                round([at + end * away, CARD[1], 2.74], radius, 0.0, 0.05, look).turned(ALONG_X)
            };
            self.add(ring(0.0, 0.265, SPUN).rounded(0.02));
            self.add(ring(0.09, 0.225, GUNMETAL));
            self.add(ring(0.17, 0.25, SPUN).rounded(0.03));
            let foot = block(
                [at + end * 0.09, CARD[1], 2.56],
                [0.15, 0.16, 0.12],
                GUNMETAL,
            );
            self.add(foot.rounded(0.03));
        }
        // Its power sockets.
        for n in 0..2 {
            self.socket([x + 3.5 + 0.56 * n as f32, -4.66, 2.44], 4, 2, 0.26);
        }
    }

    /// A black connector with `across` by `down` openings.
    fn socket(&mut self, at: [f32; 3], across: u32, down: u32, high: f32) {
        const STEP: f32 = 0.125;
        let (w, d) = (across as f32 * STEP + 0.05, down as f32 * STEP + 0.05);
        self.add(stand(at, [w, d, high], PLASTIC).rounded(0.02));
        let mut inside = String::new();
        for n in 0..across * down {
            let (x, y) = ((n % across) as f32 * STEP, (n / across) as f32 * STEP);
            let (x, y) = (x + 0.04, y + 0.04);
            let _ = write!(
                inside,
                r##"<rect x="{x}" y="{y}" width=".095" height=".095" rx=".015" fill="#ff0000" stroke="#003800" stroke-width=".012"/>"##
            );
        }
        let print = self.print(w, d, &inside);
        self.add(stand([at[0], at[1], at[2] + high], [w, d, 0.004], PLASTIC).printed(print));
        for n in 0..across * down {
            let x = at[0] - w * 0.5 + 0.0875 + (n % across) as f32 * STEP;
            let y = at[1] - d * 0.5 + 0.0875 + (n / across) as f32 * STEP;
            let pin = [x, y, at[2] + high + 0.004];
            self.add(block(pin, [0.018, 0.018, 0.006], TIN).rounded(0.0));
        }
    }

    /// A folded steel shell with a print on its lid.
    fn shell(&mut self, x: f32, y: f32, [w, d, h]: [f32; 3], lines: &[&str]) {
        self.take(x, y, w + 0.15, d + 0.15);
        self.add(stand([x, y, 0.0], [w, d, h], STEEL).rounded(0.035));
        let mut inside = format!(
            r##"<rect x=".06" y=".06" width="{}" height="{}" rx=".03" fill="none" stroke="#500000" stroke-width=".014"/><path d="M{} 0V{d}" stroke="#a00000" stroke-width=".012"/>"##,
            w - 0.12,
            d - 0.12,
            w * 0.78,
        );
        for (n, line) in lines.iter().enumerate() {
            inside += &text(w * 0.4, d * 0.5 + 0.12 * n as f32, 0.085, "#700000", line);
        }
        let print = self.print(w, d, &inside);
        let mut lid = stand([x, y, h], [w - 0.05, d - 0.05, 0.004], STEEL);
        lid.look.rough = 0.38;
        self.add(lid.printed(print));
        // Springs on the side to the viewer, and feet.
        let front = y - d * 0.5 - 0.006;
        for n in 0..3 {
            let at = [x + (n as f32 - 1.0) * w * 0.28, front, h * 0.58];
            self.add(block(at, [w * 0.085, 0.01, h * 0.2], STEEL).rounded(0.01));
            let slit = [at[0], front - 0.004, h * 0.33];
            self.add(block(slit, [w * 0.085, 0.008, 0.012], VOID).rounded(0.0));
        }
        for side in [-1.0, 1.0] {
            let at = [x + side * (w * 0.5 + 0.02), y, 0.04];
            self.add(block(at, [0.03, 0.06, 0.04], TIN));
        }
    }

    /// The ports of the back at the left, and the one to the network at the right.
    fn ports(&mut self) {
        self.shell(-8.65, 5.62, [1.3, 1.15, 1.0], &["2.5G LAN", "USB 3.2"]);
        self.shell(-8.75, 4.42, [1.05, 0.7, 0.42], &["HDMI"]);
        self.shell(-8.65, 3.35, [1.25, 0.95, 0.85], &["USB 3.2", "GEN 2"]);
        self.shell(-8.65, 2.15, [1.25, 0.95, 0.85], &["USB 4", "TYPE C"]);
        self.shell(-8.75, 1.08, [1.05, 0.7, 0.42], &["DP 2.1"]);
        let (x, y) = (-8.65, 0.0);
        self.take(x, y, 1.4, 1.2);
        self.add(stand([x + 0.1, y, 0.0], [1.0, 1.05, 0.62], PLASTIC).rounded(0.04));
        for (n, color) in [[0.10, 0.28, 0.5], [0.12, 0.45, 0.16], [0.55, 0.22, 0.25]]
            .into_iter()
            .enumerate()
        {
            let at = [x - 0.5, y - 0.33 + 0.33 * n as f32, 0.36];
            let jack = round(at, 0.13, 0.06, 0.14, look(color, 0.4, 0.0, Grain::Plain));
            self.add(jack.turned(ALONG_X).rounded(0.02));
        }
        let audio = self.label(0.8, 0.5, 0.11, &["HD AUDIO"]);
        self.add(stand([x + 0.1, y, 0.62], [0.8, 0.5, 0.004], PLASTIC).printed(audio));

        let (x, y) = (6.1, 1.2);
        self.take(x, y, 1.2, 1.5);
        self.add(stand([x, y, 0.0], [1.0, 1.3, 0.84], STEEL).rounded(0.035));
        // Its opening looks at the viewer, with contacts and two lamps.
        let front = y - 0.65;
        self.add(block([x, front, 0.38], [0.4, 0.012, 0.29], PLASTIC));
        self.add(block([x, front - 0.006, 0.36], [0.31, 0.012, 0.2], VOID));
        self.add(block([x, front - 0.006, 0.12], [0.12, 0.012, 0.05], VOID));
        for n in 0..8 {
            let at = [x - 0.21 + 0.06 * n as f32, front - 0.012, 0.47];
            self.add(block(at, [0.014, 0.012, 0.08], GOLD).rounded(0.004));
        }
        for side in [-1.0, 1.0] {
            let at = [x + side * 0.43, front - 0.004, 0.72];
            let lamp = look([0.25, 0.3, 0.12], 0.3, 0.0, Grain::Plain);
            self.add(block(at, [0.05, 0.012, 0.035], lamp));
            for part in [-0.35, 0.35] {
                let at = [x + side * 0.505, y + part, 0.5];
                self.add(block(at, [0.01, 0.12, 0.2], STEEL).rounded(0.01));
            }
        }
    }

    /// One server, right of the board, where `draw.wgsl` takes the look of all of them from.
    fn server(&mut self) {
        let [x, y, z] = [8.45, 1.2, 0.24];
        let case = look([0.075, 0.078, 0.08], 0.4, 1.0, Grain::BrushedX);
        self.add(block([x, y + 0.01, z], [0.89, 0.73, 0.225], case).rounded(0.02));
        // The lid: a seam, a row of vents, screws and a pressed field for the logo.
        self.add(block([x, y - 0.42, 0.466], [0.89, 0.3, 0.012], case).rounded(0.012));
        self.add(block([x, y + 0.31, 0.466], [0.89, 0.415, 0.012], case).rounded(0.012));
        for n in 0..26 {
            let at = [x - 0.72 + 0.0576 * n as f32, y + 0.58, 0.4785];
            self.add(block(at, [0.014, 0.085, 0.002], VOID).rounded(0.0));
        }
        for (dx, dy) in [
            (-0.82, -0.62),
            (0.82, -0.62),
            (-0.82, 0.64),
            (0.82, 0.64),
            (-0.82, -0.06),
            (0.82, -0.06),
        ] {
            self.add(round([x + dx, y + dy, 0.48], 0.026, 0.0, 0.004, SCREW));
            self.add(block([x + dx, y + dy, 0.485], [0.015, 0.004, 0.001], VOID).rounded(0.0));
        }
        // The front: ears to hold it, drives with their latches, a grille and a button.
        let front = y - 0.725;
        for side in [-1.0, 1.0] {
            let ear = block(
                [x + side * 0.85, front - 0.01, z],
                [0.05, 0.02, 0.235],
                STEEL,
            );
            self.add(ear.rounded(0.012));
            for up in [-0.13, 0.13] {
                let hole = round(
                    [x + side * 0.85, front - 0.031, z + up],
                    0.022,
                    0.0,
                    0.002,
                    VOID,
                );
                self.add(hole.turned(FACING));
            }
        }
        self.add(block([x, front, z], [0.795, 0.008, 0.22], VOID).rounded(0.0));
        for n in 0..12 {
            let at = [
                x - 0.685 + 0.19 * (n % 6) as f32,
                z - 0.08 + 0.2 * (n / 6) as f32,
            ];
            self.add(
                block([at[0], front - 0.012, at[1]], [0.086, 0.012, 0.088], case).rounded(0.01),
            );
            let grille = [at[0] - 0.022, front - 0.0245, at[1] - 0.012];
            for line in 0..6 {
                let at = [grille[0], grille[1], grille[2] - 0.05 + 0.02 * line as f32];
                self.add(block(at, [0.05, 0.002, 0.005], VOID).rounded(0.0));
            }
            let latch = [at[0] - 0.02, front - 0.028, at[1] + 0.066];
            self.add(block(latch, [0.048, 0.006, 0.009], SPUN).rounded(0.004));
        }
        self.add(block([x + 0.58, front - 0.01, z], [0.2, 0.012, 0.19], case).rounded(0.01));
        for n in 0..63 {
            let at = [
                x + 0.415 + 0.028 * (n % 9) as f32,
                z - 0.13 + 0.042 * (n / 9) as f32,
            ];
            let hole = round([at[0], front - 0.0225, at[1]], 0.0105, 0.0, 0.002, VOID);
            self.add(hole.turned(FACING));
        }
        let button = round([x + 0.72, front - 0.024, z + 0.08], 0.045, 0.0, 0.006, SPUN);
        self.add(button.turned(FACING).rounded(0.01));
    }

    fn slots(&mut self) {
        // A drive under its metal cover.
        let (x, y) = (0.75, 0.55);
        self.take(x, y, 4.3, 1.0);
        self.silk_box(x, y, 4.25, 0.92);
        self.add(stand([x, y, 0.06], [3.75, 0.72, 0.03], BOARD));
        self.add(stand([x - 1.95, y, 0.0], [0.2, 0.86, 0.22], PLASTIC).rounded(0.03));
        self.add(stand([x, y, 0.09], [3.6, 0.7, 0.1], GUNMETAL).rounded(0.03));
        for n in 0..5 {
            let at = [x, y - 0.27 + 0.135 * n as f32, 0.19];
            self.add(stand(at, [3.6, 0.075, 0.09], GUNMETAL).rounded(0.02));
        }
        let words = self.label(1.5, 0.42, 0.13, &["NVMe  M.2", "4 TB   PCIe 5.0"]);
        let plate = stand([x + 0.85, y, 0.28], [1.5, 0.42, 0.008], GUNMETAL);
        self.add(plate.printed(words));
        self.screw(x + 1.95, y, 0.12, 0.1);
        // Slots for more cards.
        self.slot(0.35, -0.75, 5.2);
        self.slot(-0.95, -1.75, 1.9);
        self.slot(1.75, -1.75, 1.9);
        self.silk(-1.75, -0.42, 0.1, "PCIE_X16_2");
        self.silk(-1.4, -1.45, 0.1, "PCIE_X1_1");
    }

    fn slot(&mut self, x: f32, y: f32, long: f32) {
        self.take(x, y, long + 0.4, 0.45);
        self.add(stand([x, y, 0.0], [long, 0.3, 0.2], PLASTIC));
        for side in [-1.0, 1.0] {
            let rail = stand([x, y + side * 0.105, 0.2], [long, 0.085, 0.1], PLASTIC);
            self.add(rail.rounded(0.015));
        }
        let pins = (long / 0.075) as i32 - 2;
        for n in 0..pins {
            let at = x - long * 0.5 + 0.1 + 0.075 * n as f32;
            if (n - pins / 5).abs() > 1 {
                for side in [-1.0, 1.0] {
                    let pin = [at, y + side * 0.052, 0.225];
                    self.add(block(pin, [0.017, 0.012, 0.03], GOLD).rounded(0.0));
                }
            } else {
                self.add(block([at, y, 0.25], [0.037, 0.07, 0.05], PLASTIC).rounded(0.0));
            }
        }
        let end = x + long * 0.5 + 0.08;
        self.add(stand([end, y, 0.0], [0.16, 0.24, 0.4], PLASTIC).rounded(0.04));
        self.add(stand([end + 0.07, y, 0.3], [0.2, 0.16, 0.06], PLASTIC).rounded(0.02));
    }

    fn connectors(&mut self) {
        // Main power at the right border.
        let (x, y) = (6.42, -1.35);
        self.take(x, y, 0.55, 2.0);
        self.socket([x, y, 0.0], 2, 12, 0.5);
        self.add(stand([x - 0.19, y, 0.1], [0.06, 0.35, 0.34], PLASTIC));
        self.silk(5.98, -2.5, 0.1, "ATX_PWR");
        for n in 0..3 {
            let y = -3.0 - 0.62 * n as f32;
            self.take(6.35, y, 0.7, 0.55);
            self.add(stand([6.35, y, 0.0], [0.56, 0.44, 0.34], PLASTIC).rounded(0.03));
            let inside = r##"<path d="M.07 .1H.43V.17H.14V.24H.07Z" fill="#ff0000" stroke="#003000" stroke-width=".012"/>"##;
            let print = self.print(0.5, 0.34, inside);
            self.add(stand([6.35, y, 0.34], [0.5, 0.34, 0.004], PLASTIC).printed(print));
        }
        // Power of the processor, at the top left.
        self.take(-3.3, 6.65, 1.2, 0.5);
        self.socket([-3.58, 6.65, 0.0], 4, 2, 0.45);
        self.socket([-3.0, 6.65, 0.0], 4, 2, 0.45);
        // Rows of pins along the lower border, and white ones for fans.
        for (n, pins) in [5, 4, 5, 6, 4, 5].into_iter().enumerate() {
            let x = -8.1 + 2.35 * n as f32;
            self.pins(x, -6.1, pins, 2, PLASTIC);
        }
        for (x, y) in [
            (-6.95, 6.75),
            (-5.65, 6.75),
            (-2.2, -6.12),
            (-8.9, -5.0),
            (3.65, 2.75),
        ] {
            self.pins(x, y, 4, 1, PALE);
            let name = self.name('J');
            self.silk(x, y - 0.33, 0.085, &name);
        }
        // The battery.
        let (x, y) = (3.05, -2.55);
        self.take(x, y, 1.1, 1.1);
        self.add(round([x, y, 0.06], 0.5, 0.0, 0.06, PLASTIC).rounded(0.02));
        self.add(round([x, y, 0.15], 0.43, 0.0, 0.05, SPUN).rounded(0.03));
        let inside = r##"<path d="M.42 .16V.3M.35 .23H.49" stroke="#800000" stroke-width=".03"/>"##
            .to_owned()
            + &text(0.42, 0.5, 0.13, "#800000", "CR2032")
            + &text(0.42, 0.65, 0.09, "#700000", "3V");
        let print = self.print(0.84, 0.84, &inside);
        self.add(round([x, y, 0.2], 0.41, 0.0, 0.004, SPUN).printed(print));
        self.add(stand([x + 0.42, y, 0.0], [0.16, 0.24, 0.24], TIN));
        for n in 0..8 {
            let at = [-8.95 + 0.42 * (n % 4) as f32, -2.05 - 0.45 * (n / 4) as f32];
            self.capacitor(at[0], at[1], 0.16, 0.4);
        }
        for n in 0..5 {
            self.capacitor(-4.35 + 0.36 * n as f32, 5.85, 0.14, 0.32);
        }
        for n in 0..4 {
            self.capacitor(3.8 + 0.36 * n as f32, 0.72, 0.14, 0.32);
        }
    }

    fn pins(&mut self, x: f32, y: f32, across: u32, down: u32, look: Look) {
        const STEP: f32 = 0.13;
        let (w, d) = (across as f32 * STEP, down as f32 * STEP);
        self.take(x, y, w + 0.12, d + 0.12);
        self.add(stand([x, y, 0.0], [w + 0.04, d + 0.04, 0.12], look));
        if down == 1 {
            self.add(stand([x, y + 0.09, 0.0], [w * 0.7, 0.04, 0.34], look));
        }
        for n in 0..across * down {
            let at = [
                x - w * 0.5 + STEP * ((n % across) as f32 + 0.5),
                y - d * 0.5 + STEP * ((n / across) as f32 + 0.5),
                0.1,
            ];
            self.add(stand(at, [0.034, 0.034, 0.24], GOLD).rounded(0.006));
        }
    }

    /// Chips with legs on every side.
    fn chips(&mut self) {
        for (x, y, side, name) in [
            (-7.75, -3.75, 0.8, "X8628E"),
            (-4.75, -4.55, 0.62, "AX211"),
            (-7.6, 0.75, 0.55, "TB500"),
            (-7.45, 4.9, 0.5, "RT1220"),
            (-7.45, 2.6, 0.42, "PS817"),
            (-6.1, -4.75, 0.45, "W25Q"),
            (-4.2, 2.35, 0.48, "RC26"),
            (2.55, 1.42, 0.55, "8125BG"),
            (4.55, 2.35, 0.62, "I226-V"),
            (4.55, 1.45, 0.36, "NCT77"),
            (0.85, 1.42, 0.4, "PCA95"),
            (3.0, -3.3, 0.36, "RAA22"),
            (5.35, -3.15, 0.52, "ASM10"),
            (-8.4, -4.3, 0.36, "PI3E"),
            (-4.45, 1.45, 0.34, "SM74"),
            (-4.9, 5.2, 0.42, "MP28"),
            (-2.0, -5.45, 0.36, "XR21"),
            (3.4, -5.95, 0.3, "LM75"),
        ] {
            self.take(x, y, side + 0.2, side + 0.2);
            self.silk_box(x, y, side + 0.2, side + 0.2);
            self.add(stand([x, y, 0.02], [side, side, 0.09], RESIN).rounded(0.02));
            let legs = (side / 0.055) as i32 - 2;
            for n in 0..legs {
                let along = (n as f32 - (legs - 1) as f32 * 0.5) * 0.055;
                let out = side * 0.5 + 0.025;
                for (px, py, w, d) in [
                    (along, out, 0.026, 0.07),
                    (along, -out, 0.026, 0.07),
                    (out, along, 0.07, 0.026),
                    (-out, along, 0.07, 0.026),
                ] {
                    self.add(stand([x + px, y + py, 0.0], [w, d, 0.025], TIN).rounded(0.004));
                }
            }
            let dot = side * 0.1;
            let inside = format!(
                r##"<circle cx="{dot}" cy="{dot}" r="{}" fill="#c00000"/>"##,
                dot * 0.45
            ) + &text(side * 0.45, side * 0.45, side * 0.19, "#006800", name)
                + &text(side * 0.45, side * 0.68, side * 0.13, "#005000", "2648 XD");
            let print = self.print(side * 0.9, side * 0.9, &inside);
            let top = [side * 0.9, side * 0.9, 0.003];
            self.add(stand([x, y, 0.11], top, RESIN).printed(print));
        }
    }

    /// Resistors, capacitors and other small parts, in groups as on a real board. They are few and
    /// dull, most of all where chats lie: many bright ones distract from the text.
    fn small_parts(&mut self) {
        let mut groups: Vec<[f32; 3]> = Vec::new();
        for _ in 0..85 {
            let x = self.chance.within(LEFT, RIGHT);
            let y = self.chance.within(BOTTOM, TOP);
            groups.push([x, y, self.chance.within(0.25, 0.9)]);
        }
        /// Right of here lie the chats, and this share of the parts is kept.
        const CHATS: (f32, f32) = (-6.4, 0.25);
        for n in 0..700 {
            let [gx, gy, wide] = groups[n % groups.len()];
            // On a grid, as a machine places them.
            let snap = |v: f32| (v / 0.055).round() * 0.055;
            let x = snap(gx + (self.chance.next() + self.chance.next() - 1.0) * wide * 1.5);
            let y = snap(gy + (self.chance.next() + self.chance.next() - 1.0) * wide * 1.5);
            let upright = self.chance.next() > 0.5;
            let kind = self.chance.next();
            let (long, thin, high) = match kind {
                k if k < 0.45 => (0.13, 0.07, 0.06),
                k if k < 0.75 => (0.17, 0.09, 0.05),
                k if k < 0.88 => (0.24, 0.15, 0.12),
                k if k < 0.96 => (0.22, 0.2, 0.09),
                _ => (0.36, 0.34, 0.24),
            };
            let (w, d) = if upright { (thin, long) } else { (long, thin) };
            let left_out = x > CHATS.0 && self.chance.next() > CHATS.1;
            if left_out || !self.is_free(x, y, w + 0.05, d + 0.05) {
                continue;
            }
            self.take(x, y, w + 0.03, d + 0.03);
            if kind >= 0.96 {
                self.coil(x, y, 0.32, "2R2");
                continue;
            }
            let body = match kind {
                k if k < 0.45 => CERAMIC,
                k if k < 0.75 => RESIN,
                k if k < 0.88 => CERAMIC,
                _ => RESIN,
            };
            let turn = if upright { about_z(90.0) } else { UPRIGHT };
            let half = [long * 0.5, thin * 0.5, high * 0.5];
            self.add(
                block([x, y, high * 0.5 + 0.004], half, body)
                    .turned(turn)
                    .rounded(0.01),
            );
            for end in [-1.0, 1.0] {
                let away = end * (long * 0.5 - long * 0.09);
                let (ex, ey) = if upright { (0.0, away) } else { (away, 0.0) };
                let half = [long * 0.1, thin * 0.5 + 0.004, high * 0.5 + 0.003];
                let cap = block([x + ex, y + ey, high * 0.5 + 0.004], half, DULL_TIN);
                self.add(cap.turned(turn).rounded(0.01));
            }
            if self.chance.next() > 0.8 && self.is_free(x + 0.16, y + 0.13, 0.2, 0.08) {
                let name = self.name(if kind < 0.45 { 'C' } else { 'R' });
                self.silk(x + 0.16, y + 0.11, 0.065, &name);
            }
        }
    }

    /// Bundles of etched lines that turn by 45 degrees and end in little holes. They come first on
    /// the sheet, so names and pads lie over them.
    fn traces(&mut self) {
        // Of their own, so they stay where they are when other parts change.
        self.chance = Chance(1_945_194_805_774_989_289);
        let mut lines = String::new();
        const CELL: f32 = 0.09;
        let mut used = std::collections::HashSet::new();
        for _ in 0..5200 {
            let count = 1 + (self.chance.next() * 9.0) as i32;
            let mut at = [
                self.chance.within(LEFT, RIGHT),
                self.chance.within(BOTTOM, TOP),
            ];
            let mut heading = (self.chance.next() * 8.0) as i32;
            let mut way = vec![at];
            for _ in 0..2 + (self.chance.next() * 3.0) as i32 {
                let angle = heading as f32 * std::f32::consts::FRAC_PI_4;
                let long = self.chance.within(0.25, 1.9);
                at = [at[0] + long * angle.cos(), at[1] + long * angle.sin()];
                way.push(at);
                heading += if self.chance.next() > 0.5 { 1 } else { -1 };
            }
            const STEP: f32 = 0.052;
            let offsets = (0..count).map(|n| (n as f32 - (count - 1) as f32 * 0.5) * STEP);
            let ways: Vec<Vec<[f32; 2]>> = offsets.map(|off| beside(&way, off)).collect();
            let mut cells = std::collections::HashSet::new();
            let mut fits = true;
            for pair in ways.iter().flat_map(|w| w.windows(2)) {
                let [a, b] = [pair[0], pair[1]];
                let long = (b[0] - a[0]).hypot(b[1] - a[1]);
                for n in 0..=(long / 0.04) as i32 {
                    let t = (n as f32 * 0.04 / long.max(0.01)).min(1.0);
                    let p = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
                    fits &= p[0] > LEFT + 0.1
                        && p[0] < RIGHT - 0.1
                        && p[1] > BOTTOM + 0.1
                        && p[1] < TOP - 0.1;
                    cells.insert(((p[0] / CELL) as i32, (p[1] / CELL) as i32));
                }
            }
            if !fits || cells.iter().any(|c| used.contains(c)) {
                continue;
            }
            used.extend(cells);
            for way in ways {
                let points: Vec<String> = way
                    .iter()
                    .map(|p| on_board(p[0], p[1]))
                    .map(|(x, y)| format!("{x:.1},{y:.1}"))
                    .collect();
                let _ = write!(
                    lines,
                    r##"<polyline points="{}" fill="none" stroke="#900000" stroke-width="5.2"/>"##,
                    points.join(" ")
                );
                for end in [way[0], way[way.len() - 1]] {
                    let (x, y) = on_board(end[0], end[1]);
                    let _ = write!(
                        lines,
                        r##"<circle cx="{x:.1}" cy="{y:.1}" r="4.6" fill="#000090"/><circle cx="{x:.1}" cy="{y:.1}" r="1.9" fill="#000"/>"##
                    );
                }
            }
        }
        self.prints.insert_str(0, &lines);
    }

    pub fn svg(&self) -> String {
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="{SHEET}" height="{SHEET}" viewBox="0 0 {SHEET} {SHEET}"><rect width="{SHEET}" height="{SHEET}" fill="#000"/>{}</svg>"##,
            self.prints
        )
    }

    /// The parts, sorted into a tree of boxes: each node is the low corner, where its children or
    /// parts start, the high corner and how many parts it holds, 0 for one with two children.
    pub fn tree(&self) -> (Vec<f32>, Vec<f32>) {
        let mut order: Vec<Part> = self.parts.clone();
        let mut nodes = vec![[0.0; 8]];
        split(&mut order, 0, 0, &mut nodes);
        let parts = order.iter().flat_map(Part::floats).collect();
        (parts, nodes.into_iter().flatten().collect())
    }
}

fn split(parts: &mut [Part], first: usize, node: usize, nodes: &mut Vec<[f32; 8]>) {
    let (mut low, mut high) = ([f32::MAX; 3], [f32::MIN; 3]);
    let (mut from, mut to) = (low, high);
    for part in parts.iter() {
        let [a, b] = part.bounds();
        for i in 0..3 {
            low[i] = low[i].min(a[i]);
            high[i] = high[i].max(b[i]);
            from[i] = from[i].min(part.at[i]);
            to[i] = to[i].max(part.at[i]);
        }
    }
    let [a, b, c] = low;
    let [d, e, f] = high;
    if parts.len() <= 3 {
        nodes[node] = [a, b, c, first as f32, d, e, f, parts.len() as f32];
        return;
    }
    let axis = (0..3)
        .max_by(|i, j| (to[*i] - from[*i]).total_cmp(&(to[*j] - from[*j])))
        .unwrap_or(0);
    parts.sort_by(|p, q| p.at[axis].total_cmp(&q.at[axis]));
    let child = nodes.len();
    nodes[node] = [a, b, c, child as f32, d, e, f, 0.0];
    nodes.extend([[0.0; 8]; 2]);
    let middle = parts.len() / 2;
    let (left, right) = parts.split_at_mut(middle);
    split(left, first, child, nodes);
    split(right, first + middle, child + 1, nodes);
}

fn on_board(x: f32, y: f32) -> (f32, f32) {
    ((x - LEFT) * DOTS, (TOP - y) * DOTS)
}

fn text(x: f32, y: f32, size: f32, color: &str, words: &str) -> String {
    format!(
        r#"<text x="{x}" y="{y}" font-family="Helvetica Neue, Arial" font-weight="600" font-size="{size}" text-anchor="middle" fill="{color}">{words}</text>"#
    )
}

/// The way `off` beside `way`, with its corners where the lines meet.
fn beside(way: &[[f32; 2]], off: f32) -> Vec<[f32; 2]> {
    let normal = |a: [f32; 2], b: [f32; 2]| {
        let long = (b[0] - a[0]).hypot(b[1] - a[1]).max(1e-4);
        [-(b[1] - a[1]) / long, (b[0] - a[0]) / long]
    };
    (0..way.len())
        .map(|n| {
            let before = normal(way[n.saturating_sub(1)], way[n.max(1)]);
            let last = way.len() - 1;
            let after = normal(way[n.min(last - 1)], way[(n + 1).min(last)]);
            let sum = [before[0] + after[0], before[1] + after[1]];
            let scale = 2.0 * off / (sum[0] * sum[0] + sum[1] * sum[1]).max(0.5);
            [way[n][0] + sum[0] * scale, way[n][1] + sum[1] * scale]
        })
        .collect()
}
