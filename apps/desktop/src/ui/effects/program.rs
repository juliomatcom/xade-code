//! Reading and checking an effect's WGSL. It runs in this process, so one that might never end is
//! refused: no loops of its own (WGSL has no recursion) and a limit on the work per pixel.

use std::path::Path;

use eframe::egui_wgpu::wgpu::naga;
use naga::{Statement, TypeInner};

use super::Kind;

const HARNESS: &str = include_str!("harness.wgsl");
/// The code of the Blood effect, also the example a model gets.
pub const BLOOD: &str = include_str!("../../../../../assets/effects/blood.wgsl");
const EMBERS: &str = include_str!("../../../../../assets/effects/embers.wgsl");
const STARS: &str = include_str!("../../../../../assets/effects/stars.wgsl");
/// The effect shipped with the Blood theme.
pub const BUILTIN_BLOOD: &str = "builtin:blood";
/// The scene of the Circuit theme. Its light is worked out beforehand by `circuit.rs`, with the same
/// `scene.wgsl`.
pub const BUILTIN_CIRCUIT: &str = "builtin:circuit";
const CIRCUIT: &str = concat!(
    include_str!("../../../../../assets/effects/circuit/scene.wgsl"),
    include_str!("../../../../../assets/effects/circuit/draw.wgsl"),
);
/// Rising sparks, for any theme.
pub const BUILTIN_EMBERS: &str = "builtin:embers";
/// A drifting sky behind the whole app, for any theme.
pub const BUILTIN_STARS: &str = "builtin:stars";

const MAX_BYTES: u64 = 64 * 1024;
/// Harness functions with a loop, and how many times it runs at most, which is fixed there.
const HARNESS_LOOPS: [(&str, u64); 6] = [
    ("cells", 9),
    ("core_band", 16),
    ("provider_place", 6),
    ("find_surface", 32),
    ("surface_at", 32),
    ("splash", 9),
];
/// Most expressions and statements one pixel may evaluate, calls included.
const MAX_WORK: u64 = 20_000;
/// Largest value a shader may hold, which must also be cleared for every pixel.
const MAX_VALUE_BYTES: u32 = 2048;
const MIN_EVERY: f64 = 1.0;
const MAX_EVERY: f64 = 3600.0;

/// When an effect runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Pace {
    Always,
    /// For `lasts` seconds, once in every `every` seconds, at a random moment of them.
    Every {
        every: f64,
        lasts: f64,
    },
}

/// The clock of one surface an effect draws on. Each has its own, always: whatever an effect does
/// on two of them, it is never in step.
#[derive(Clone, Copy, Debug)]
pub(super) struct Clock {
    kind: Kind,
    /// Which of its kind it is.
    number: u8,
    /// Other moments every time the app starts.
    seed: u64,
}

impl Clock {
    pub fn new(kind: Kind, number: u8, seed: u64) -> Clock {
        Clock { kind, number, seed }
    }

    /// From 0 to 1, by SplitMix64: unrelated numbers for neighboring `n`.
    fn chance(self, n: u64) -> f64 {
        let own = ((self.kind.code() as u64) << 48) | (u64::from(self.number) << 40);
        let mut x =
            (self.seed ^ own).wrapping_add(n.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((x ^ (x >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    }

    /// How far this clock is ahead, as a part of a whole turn.
    pub fn ahead(self) -> f64 {
        self.chance(u64::MAX - 1)
    }

    /// Which turn of `every` seconds `now` is in.
    pub fn turn(self, now: f64, every: f64) -> u64 {
        (now / every + self.ahead()).max(0.0) as u64
    }

    /// When the run in `turn` begins.
    pub fn start(self, turn: u64, every: f64, lasts: f64) -> f64 {
        (turn as f64 - self.ahead()) * every + self.chance(turn) * (every - lasts)
    }

    /// The number a run has for the effect, which it may use as a seed.
    pub fn cycle(self, turn: u64) -> f32 {
        (self.chance(turn.wrapping_add(1 << 32)) * 1024.0).floor() as f32
    }
}

/// A surface an effect draws on, what must be there or nothing is drawn, and when it runs.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Host {
    pub kind: Kind,
    pub needs: Vec<Kind>,
    pub pace: Pace,
}

/// A checked effect, ready for the GPU.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Source {
    pub wgsl: String,
    pub on: Vec<Host>,
    /// It takes the place of the background picture, which is then its still version.
    pub replaces_picture: bool,
    /// It shows how busy the computer is.
    pub reads_load: bool,
    pub reads_providers: bool,
}

/// Blocking: reads and checks the effect named `source`.
pub(super) fn load(source: &str, data_dir: &Path) -> Result<Source, String> {
    check_named(source, &read(source, data_dir)?)
}

/// Blocking: the code of the effect named `source`: a shipped one or a file, relative to
/// `data_dir`.
pub(super) fn read(source: &str, data_dir: &Path) -> Result<String, String> {
    match source {
        BUILTIN_BLOOD => Ok(BLOOD.into()),
        BUILTIN_CIRCUIT => Ok(CIRCUIT.into()),
        BUILTIN_EMBERS => Ok(EMBERS.into()),
        BUILTIN_STARS => Ok(STARS.into()),
        _ if source.starts_with("builtin:") => Err(format!("there is no {source}")),
        _ => {
            let path = data_dir.join(xade_core::proc::expand_home(source));
            // The code goes to the model that changes it, so no other file may be taken for one,
            // nor one that a link leads to.
            let real = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if !is_wgsl(&path) || !is_wgsl(&real) {
                return Err(format!("{source} is not a .wgsl file"));
            }
            let meta = std::fs::metadata(&path).map_err(|e| format!("{source}: {e}"))?;
            if !meta.is_file() || meta.len() > MAX_BYTES {
                return Err(format!("{source} must be a file of at most 64 KB"));
            }
            std::fs::read_to_string(&path).map_err(|e| format!("{source}: {e}"))
        }
    }
}

fn is_wgsl(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("wgsl"))
}

/// The folder beside `settings.json` that keeps the effects a model wrote.
const FOLDER: &str = "effects";

/// Blocking: the `effect` value for what a model gave: a name or file that works stays as it is,
/// and code is checked and kept in a file.
pub fn keep(given: &str, data_dir: &Path) -> Result<String, String> {
    // Broken code too, so the model is told what is wrong with it.
    if !given.contains(['\n', '{']) {
        return load(given, data_dir).map(|_| given.to_owned());
    }
    if given.len() as u64 > MAX_BYTES {
        return Err("an effect must be at most 64 KB".into());
    }
    check(given)?;
    crate::settings::background::keep_file(data_dir, FOLDER, "wgsl", given)
}

/// Checks `user`, an effect's code, and adds the harness to it.
pub(super) fn check(user: &str) -> Result<Source, String> {
    check_as(user, false)
}

/// The same for the code of `source`: a scene of ours has loops, which end.
pub(super) fn check_named(source: &str, code: &str) -> Result<Source, String> {
    check_as(code, source == BUILTIN_CIRCUIT)
}

fn check_as(user: &str, ours: bool) -> Result<Source, String> {
    let (on, replaces_picture) = directives(user)?;
    let wgsl = format!("{user}\n{HARNESS}");
    let module = naga::front::wgsl::parse_str(&wgsl).map_err(|e| {
        let line = e.location(&wgsl).map_or(0, |at| at.line_number);
        format!("line {line}: {}", e.message())
    })?;
    if !ours {
        limit(&module)?;
    }
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .map_err(|e| {
        let line = e.location(&wgsl).map_or(0, |at| at.line_number);
        format!("line {line}: {}", e.as_inner())
    })?;
    let reads = |names: &[&str]| names.iter().any(|name| user.contains(name));
    Ok(Source {
        wgsl,
        on,
        replaces_picture,
        reads_load: reads(&[".load", ".flow", "core_"]),
        reads_providers: reads(&[".providers", "provider_"]),
    })
}

/// The `// @on`, `// @needs`, `// @every` and `// @replaces background_image` lines. `@needs` and `@every` belong to the
/// `@on` before them, or to the first one when there is none before.
fn directives(user: &str) -> Result<(Vec<Host>, bool), String> {
    let (mut on, mut replaces) = (Vec::<Host>::new(), false);
    // What the last `@on` needs, when it runs and where its hosts start.
    let (mut needs, mut pace, mut start) = (Vec::new(), Pace::Always, 0);
    for line in user.lines() {
        let Some(rest) = line.trim().strip_prefix("// @") else {
            continue;
        };
        let mut words = rest.split_whitespace();
        let name = words.next().unwrap_or_default();
        let kinds = |words: std::str::SplitWhitespace<'_>| {
            words
                .map(|w| Kind::named(w).ok_or_else(|| format!("@{name}: unknown surface {w}")))
                .collect::<Result<Vec<_>, _>>()
        };
        match name {
            "on" => {
                let hosts = kinds(words)?;
                if hosts.is_empty() || hosts.iter().any(|k| !k.is_host()) {
                    return Err("@on takes window, sidebar, quota and background".into());
                }
                if !on.is_empty() {
                    needs.clear();
                    pace = Pace::Always;
                }
                start = on.len();
                for kind in hosts {
                    if on.iter().any(|h| h.kind == kind) {
                        return Err("@on names each surface once".into());
                    }
                    let needs = needs.clone();
                    on.push(Host { kind, needs, pace });
                }
            }
            "needs" => {
                needs = kinds(words)?;
                for host in &mut on[start..] {
                    host.needs.clone_from(&needs);
                }
            }
            "every" => {
                let numbers: Vec<f64> = words.map(|w| w.parse().unwrap_or(f64::NAN)).collect();
                pace = match numbers[..] {
                    [every, lasts]
                        if (MIN_EVERY..=MAX_EVERY).contains(&every)
                            && lasts > 0.0
                            && lasts <= every =>
                    {
                        Pace::Every { every, lasts }
                    }
                    _ => return Err(
                        "@every takes the seconds between runs (1 to 3600) and how long one lasts"
                            .into(),
                    ),
                };
                for host in &mut on[start..] {
                    host.pace = pace;
                }
            }
            "replaces" => {
                if !words.eq(["background_image"]) {
                    return Err("@replaces takes background_image".into());
                }
                replaces = true;
            }
            _ => return Err(format!("unknown directive @{name}")),
        }
    }
    if on.is_empty() {
        let kind = Kind::Window;
        on.push(Host { kind, needs, pace });
    }
    let others = |h: &Host| h.needs.iter().any(|k| *k != Kind::Background);
    if on.iter().any(|h| h.kind == Kind::Background && others(h)) {
        return Err("background holds no other surface to @need; give it an @on of its own".into());
    }
    if replaces && !on.iter().any(|h| h.kind == Kind::Background) {
        return Err("@replaces background_image needs @on background".into());
    }
    Ok((on, replaces))
}

/// Refuses what could hang or slow the app.
fn limit(module: &naga::Module) -> Result<(), String> {
    if module.entry_points.len() != 2 || !module.overrides.is_empty() {
        return Err("an effect has no entry points or overrides of its own".into());
    }
    let known = ["fx", "_fx_smooth", "_fx_logos", "_fx_board", "_fx_light"];
    let own = |g: &naga::GlobalVariable| g.name.as_deref().is_some_and(|n| known.contains(&n));
    if module
        .global_variables
        .iter()
        .any(|(_, g)| g.space != naga::AddressSpace::Private && !own(g))
    {
        return Err("an effect has no bindings of its own".into());
    }
    for (_, ty) in module.types.iter() {
        let sized = !matches!(
            ty.inner,
            TypeInner::Array {
                size: naga::ArraySize::Dynamic,
                ..
            }
        );
        if !sized || ty.inner.size(module.to_ctx()) > MAX_VALUE_BYTES {
            return Err(format!("no value may be over {MAX_VALUE_BYTES} bytes"));
        }
    }
    // Functions come after the ones they call.
    let mut work: Vec<u64> = Vec::with_capacity(module.functions.len());
    for (_, function) in module.functions.iter() {
        let name = function.name.as_deref().unwrap_or_default();
        let times = HARNESS_LOOPS
            .iter()
            .find(|(known, _)| *known == name)
            .map(|(_, times)| *times);
        let mut cost = function.expressions.len() as u64;
        block_work(&function.body, times.is_some(), &work, &mut cost)
            .map_err(|e| format!("in {name}: {e}"))?;
        cost = cost.saturating_mul(times.unwrap_or(1));
        if cost > MAX_WORK {
            return Err(format!("{name} does too much work for every pixel"));
        }
        work.push(cost);
    }
    Ok(())
}

fn block_work(
    block: &naga::Block,
    trusted: bool,
    work: &[u64],
    cost: &mut u64,
) -> Result<(), &'static str> {
    for statement in block.iter() {
        *cost = cost.saturating_add(1);
        match statement {
            Statement::Block(inner) => block_work(inner, trusted, work, cost)?,
            Statement::If { accept, reject, .. } => {
                // A pixel takes one side, at most the dearer.
                let (mut yes, mut no) = (0, 0);
                block_work(accept, trusted, work, &mut yes)?;
                block_work(reject, trusted, work, &mut no)?;
                *cost = cost.saturating_add(yes.max(no));
            }
            Statement::Switch { cases, .. } => {
                for case in cases {
                    block_work(&case.body, trusted, work, cost)?;
                }
            }
            Statement::Loop {
                body, continuing, ..
            } => {
                if !trusted {
                    return Err("loops are not allowed");
                }
                block_work(body, trusted, work, cost)?;
                block_work(continuing, trusted, work, cost)?;
            }
            Statement::Call { function, .. } => {
                // A call to a function not seen yet would be recursion, which is not valid.
                let called = work.get(function.index()).ok_or("recursion")?;
                *cost = cost.saturating_add(*called);
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const PLAIN: &str = "fn effect(p: vec2f) -> vec4f { return vec4f(1.0); }";

    #[test]
    fn shipped_effects_are_valid() {
        let blood = load(BUILTIN_BLOOD, Path::new("")).unwrap();
        let host = |kind, needs: &[Kind]| Host {
            kind,
            needs: needs.to_vec(),
            pace: Pace::Always,
        };
        let needs: Vec<_> = blood.on.iter().map(|h| (h.kind, &h.needs[..])).collect();
        assert_eq!(
            needs,
            [
                (Kind::Background, &[][..]),
                (Kind::Quota, &[Kind::Quota, Kind::StatusBar][..]),
                (Kind::Sidebar, &[Kind::Session, Kind::StatusBar][..]),
            ]
        );
        assert!(blood.replaces_picture);
        assert_eq!(blood.on[0].pace, Pace::Always);
        assert!(blood.on[1..]
            .iter()
            .all(|h| matches!(h.pace, Pace::Every { .. })));
        let embers = load(BUILTIN_EMBERS, Path::new("")).unwrap();
        assert_eq!(embers.on, [host(Kind::Sidebar, &[])]);
        let stars = load(BUILTIN_STARS, Path::new("")).unwrap();
        assert_eq!(stars.on, [host(Kind::Background, &[])]);
        assert!(!stars.replaces_picture);
        let circuit = load(BUILTIN_CIRCUIT, Path::new("")).unwrap();
        assert_eq!(circuit.on, [host(Kind::Background, &[])]);
        assert!(circuit.replaces_picture && circuit.reads_load && circuit.reads_providers);
        assert!(!blood.reads_load && !stars.reads_providers);
        // Only by its name: the same code from anybody else is refused.
        assert!(check(CIRCUIT).is_err());
        assert!(load("builtin:nope", Path::new("")).is_err());
    }

    const DOCS: &str = include_str!("../../../../../docs/settings.md");

    #[test]
    fn the_examples_in_the_docs_work() {
        let examples: Vec<Source> = DOCS
            .split("```wgsl\n")
            .skip(1)
            .map(|code| check(code.split("```").next().unwrap()).unwrap())
            .collect();
        assert_eq!(examples.len(), 2);
        assert_eq!(examples[0].on[0].needs, [Kind::Tab, Kind::MessageBox]);
        assert_eq!(examples[1].on[0].needs, [Kind::Session, Kind::StatusBar]);
    }

    /// Users and models learn what there is only from the docs, which the prompt embeds.
    #[test]
    fn anybodys_effect_can_show_the_computer_and_its_providers() {
        let of = |light: &str| {
            let code = format!("fn effect(p: vec2f) -> vec4f {{ return vec4f({light}); }}");
            let checked = check(&code).unwrap();
            (checked.reads_load, checked.reads_providers)
        };
        // Eight bands, as a model would write them without a loop.
        let bands: Vec<String> = (0..8).map(|i| format!("core_band({i}, 8)")).collect();
        assert_eq!(of(&bands.join(" + ")), (true, false));
        assert_eq!(
            of("usage_color(fx.load.gpu), provider_place(2).x"),
            (true, true)
        );
        // Each alone is enough to be given what it needs.
        assert_eq!(of("provider_logo(0, p)"), (false, true));
        assert_eq!(of("1.0"), (false, false));
    }

    #[test]
    fn the_docs_list_every_surface_and_helper() {
        for line in HARNESS.lines() {
            let surface = line
                .strip_prefix("const ")
                .and_then(|l| l.split_once(": f32 = "))
                .filter(|(name, _)| !name.starts_with("BEHIND_"))
                .map(|(name, _)| name);
            if let Some(name) = surface {
                let lower = name.to_lowercase();
                assert!(Kind::named(&lower).is_some(), "{name}");
                let cells = format!("| `{lower}` | `{name}` |");
                assert!(DOCS.contains(&cells), "{name} is not in the table");
            }
            let helper = line
                .strip_prefix("fn ")
                .and_then(|l| l.split_once('('))
                .filter(|(name, _)| !name.starts_with("_fx"));
            if let Some((name, _)) = helper {
                assert!(DOCS.contains(&format!("`{name}(")), "{name} is not listed");
            }
        }
    }

    #[test]
    fn a_models_code_is_kept_only_when_it_works() {
        let dir = tempfile::tempdir().unwrap();
        let path = keep(PLAIN, dir.path()).unwrap();
        assert!(path.starts_with("effects/") && path.ends_with(".wgsl"));
        assert_eq!(read(&path, dir.path()).unwrap(), PLAIN);
        assert_eq!(keep(BUILTIN_EMBERS, dir.path()).unwrap(), BUILTIN_EMBERS);
        assert!(keep("builtin:honey", dir.path()).is_err());
        assert!(keep("fn effect(p: vec2f) -> vec4f { loop {} }", dir.path()).is_err());
        let kept = std::fs::read_dir(dir.path().join("effects")).unwrap();
        assert_eq!(kept.count(), 1);
    }

    #[test]
    fn a_file_is_read_from_the_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("mine.wgsl"), PLAIN).unwrap();
        assert_eq!(
            load("mine.wgsl", dir.path()).unwrap().on[0].kind,
            Kind::Window
        );
        assert!(load("missing.wgsl", dir.path()).is_err());
    }

    /// What is read is sent to the model that changes effects.
    #[test]
    fn only_wgsl_files_are_read() {
        let dir = tempfile::tempdir().unwrap();
        for name in [".env", "id_rsa", "notes.txt"] {
            std::fs::write(dir.path().join(name), "KEY=secret").unwrap();
            let error = read(name, dir.path()).unwrap_err();
            assert!(error.contains("not a .wgsl file"), "{error}");
            assert!(!error.contains("secret"));
        }
        #[cfg(unix)]
        {
            let link = dir.path().join("link.wgsl");
            std::os::unix::fs::symlink(dir.path().join(".env"), link).unwrap();
            assert!(read("link.wgsl", dir.path()).is_err());
        }
        std::fs::write(dir.path().join("LOUD.WGSL"), PLAIN).unwrap();
        assert!(read("LOUD.WGSL", dir.path()).is_ok());
    }

    #[test]
    fn code_is_never_taken_for_a_file_name() {
        let dir = tempfile::tempdir().unwrap();
        let spaced = PLAIN.replace("fn effect", "fn\n  effect");
        assert!(keep(&spaced, dir.path()).unwrap().ends_with(".wgsl"));
        for broken in ["fn other() -> f32 { return 1.0; }", "// @on window\nlet x"] {
            let error = keep(broken, dir.path()).unwrap_err();
            assert!(error.starts_with("line "), "{error}");
        }
    }

    #[test]
    fn code_that_could_hang_the_app_is_refused() {
        let refused = |code: &str, why: &str| {
            let error = check(code).unwrap_err();
            assert!(error.contains(why), "{error}");
        };
        for body in ["loop {}", "while (true) {}", "for (;;) {}"] {
            refused(
                &format!("fn effect(p: vec2f) -> vec4f {{ {body} return vec4f(1.0); }}"),
                "loops",
            );
        }
        // The sides of an `if` never both run, so only the dearer counts.
        let calls = |n: usize| "x += fbm(p + x); ".repeat(n);
        let sides = |yes, no| {
            format!(
                "fn effect(p: vec2f) -> vec4f {{ var x = 0.0; if (p.x > 9.0) {{ {} }} else {{ {} }} return vec4f(x); }}",
                calls(yes),
                calls(no)
            )
        };
        assert!(check(&sides(25, 25)).is_ok());
        refused(&sides(0, 400), "too much work");
        // Each function calls the one before twice: 2^30 calls in a short file.
        let mut fan = String::from("fn f0(x: f32) -> f32 { return x + 1.0; }\n");
        for i in 1..=30 {
            let j = i - 1;
            fan += &format!("fn f{i}(x: f32) -> f32 {{ return f{j}(x) + f{j}(x + 1.0); }}\n");
        }
        fan += "fn effect(p: vec2f) -> vec4f { return vec4f(f30(p.x)); }";
        refused(&fan, "too much work");
        refused(
            &format!("var<private> big: array<f32, 100000>;\n{PLAIN}"),
            "bytes",
        );
        refused(
            &format!("@group(1) @binding(0) var<uniform> mine: vec4f;\n{PLAIN}"),
            "bindings",
        );
        refused(
            &format!("@fragment fn other() {{}}\n{PLAIN}"),
            "entry points",
        );
        assert!(check("fn f(x: f32) -> f32 { return f(x); }").is_err());
    }

    #[test]
    fn only_a_background_replaces_the_picture() {
        let of = |lines: &str| check(&format!("{lines}\n{PLAIN}")).map(|s| s.replaces_picture);
        assert_eq!(
            of("// @on background\n// @replaces background_image"),
            Ok(true)
        );
        assert_eq!(of("// @on background"), Ok(false));
        assert!(of("// @replaces background_image")
            .unwrap_err()
            .contains("needs @on background"));
        assert!(of("// @on background\n// @replaces sidebar").is_err());
    }

    #[test]
    fn needs_belong_to_the_surface_named_before_them() {
        let on = |lines: &str| check(&format!("{lines}\n{PLAIN}")).unwrap().on;
        let first = on("// @needs tab\n// @on window sidebar");
        assert!(first.iter().all(|h| h.needs == [Kind::Tab]), "{first:?}");
        let each = on("// @on window\n// @needs tab\n// @on sidebar");
        assert_eq!(each[0].needs, [Kind::Tab]);
        assert!(each[1].needs.is_empty());
        let paced = on("// @on window\n// @every 9 2\n// @on sidebar\n// @every 7 3");
        let every = |every, lasts| Pace::Every { every, lasts };
        assert_eq!(paced[0].pace, every(9.0, 2.0));
        assert_eq!(paced[1].pace, every(7.0, 3.0));
        assert!(on("// @every 9 2\n// @on window sidebar")
            .iter()
            .all(|h| h.pace == every(9.0, 2.0)));
        assert_eq!(each[1].pace, Pace::Always);
        let alone = on("// @needs message_box");
        assert_eq!(alone[0].kind, Kind::Window);
        assert_eq!(alone[0].needs, [Kind::MessageBox]);
        assert!(check(&format!("// @on window\n// @on window\n{PLAIN}")).is_err());
        assert!(check(&format!("// @on background\n// @needs tab\n{PLAIN}")).is_err());
    }

    #[test]
    fn errors_name_the_line_of_the_file() {
        let error = check("\n\nfn effect(p: vec2f) -> vec4f { return nope; }").unwrap_err();
        assert!(error.starts_with("line 3"), "{error}");
        assert!(check(&format!("// @on tab\n{PLAIN}")).is_err());
        assert!(check(&format!("// @every 5 9\n{PLAIN}")).is_err());
        assert!(check(&format!("// @every 5 1 often\n{PLAIN}")).is_err());
        assert!(check(&format!("// @evry 5 1\n{PLAIN}")).is_err());
    }
}
