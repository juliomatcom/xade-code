#![allow(clippy::unwrap_used)]

use std::time::Instant;

use eframe::egui::{pos2, vec2, Color32};

use super::*;

const BACKGROUND: Color32 = Color32::from_rgb(12, 12, 12);
const PILL: Color32 = Color32::from_rgb(30, 30, 30);

thread_local! {
    pub(super) static COLORS: Cell<Option<[Color32; 4]>> = const { Cell::new(None) };
}

const SIZE: egui::Vec2 = vec2(480.0, 300.0);

fn pane() -> Rect {
    Rect::from_min_size(egui::Pos2::ZERO, SIZE)
}

/// A pane with an active tab, a message box and, when asked, no box.
fn scene(ui: &egui::Ui, with_box: bool) {
    ui.painter().rect_filled(pane(), 0, BACKGROUND);
    let layer = begin(ui, Kind::Window, pane(), 9);
    let tab = Rect::from_min_size(pos2(20.0, 6.0), vec2(140.0, 26.0));
    ui.painter().rect_filled(tab, 6, PILL);
    mark(ui, Kind::Tab, tab, 6, true);
    if with_box {
        let input = Rect::from_min_size(pos2(12.0, 220.0), vec2(456.0, 68.0));
        ui.painter().rect_filled(input, 14, PILL);
        mark(ui, Kind::MessageBox, input, 14, false);
    }
    end(ui, layer);
}

/// Compiles `source` as the app does and waits for it.
fn install(ctx: &egui::Context, render_state: &RenderState, source: &str) {
    init(render_state);
    set(ctx, Some(source), true, PathBuf::new());
    let asked = Instant::now();
    while ENGINE.with_borrow(|e| e.program.is_none()) {
        assert_eq!(begin_frame(ctx), None);
        assert!(asked.elapsed() < Duration::from_secs(30), "never compiled");
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub(super) fn render_state() -> RenderState {
    egui_kittest::wgpu::create_render_state(
        egui_kittest::wgpu::default_wgpu_setup(),
        eframe::egui_wgpu::RendererOptions::PREDICTABLE,
    )
}

/// One frame of the scene: how many callbacks it draws and when it wants the next frame.
fn frame(ctx: &egui::Context, time: f64, focused: bool, with_box: bool) -> (usize, Duration) {
    let input = egui::RawInput {
        screen_rect: Some(pane()),
        time: Some(time),
        focused,
        ..Default::default()
    };
    let mut output = ctx.run_ui(input, |ui| {
        assert_eq!(begin_frame(ui.ctx()), None);
        scene(ui, with_box);
    });
    output.textures_delta.clear();
    let drawn = output
        .shapes
        .iter()
        .filter(|s| matches!(s.shape, egui::Shape::Callback(_)))
        .count();
    let delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
    (drawn, delay)
}

/// A context past its first frames, which egui always repeats.
fn settled() -> egui::Context {
    let ctx = egui::Context::default();
    for _ in 0..3 {
        frame(&ctx, 0.0, true, true);
    }
    ctx
}

#[test]
fn without_an_effect_nothing_is_drawn_marked_or_asked_for() {
    let ctx = settled();
    assert_eq!(frame(&ctx, 1.0, true, true), (0, Duration::MAX));
    ENGINE.with_borrow(|e| assert!(e.surfaces.is_empty()));
}

#[test]
fn an_effect_costs_frames_only_while_it_runs() {
    let ctx = settled();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mine.wgsl");
    let code = "// @needs message_box\n// @every 20 10\nfn effect(p: vec2f) -> vec4f { return vec4f(1.0); }";
    std::fs::write(&path, code).unwrap();
    install(&ctx, &render_state(), path.to_str().unwrap());
    let start = |turn| Clock::new(Kind::Window, 0, 0).start(turn, 20.0, 10.0);
    let running = frame(&ctx, start(4) + 0.5, true, true);
    assert_eq!(running.0, 1);
    assert!(running.1 <= FRAME, "{running:?}");
    // Between two runs: one wake-up, when the next one starts.
    let (drawn, wait) = frame(&ctx, start(5) - 0.2, true, true);
    assert_eq!(drawn, 0);
    assert!((0.1..=0.3).contains(&wait.as_secs_f64()), "{wait:?}");
    assert!(!drawing());
    // In the background, and in a window with no message box to fall on.
    assert_eq!(frame(&ctx, start(5) + 0.5, false, true), (0, Duration::MAX));
    assert_eq!(frame(&ctx, start(5) + 0.6, true, false), (0, Duration::MAX));
    // Turned off.
    set(&ctx, None, true, PathBuf::new());
    assert_eq!(frame(&ctx, start(5) + 0.7, true, true), (0, Duration::MAX));
}

#[test]
fn an_effect_stays_still_with_animations_off() {
    let ctx = settled();
    install(&ctx, &render_state(), "builtin:embers");
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    frame(&ctx, 1.0, true, true);
    assert_eq!(frame(&ctx, 1.1, true, true), (0, Duration::MAX));
}

#[test]
fn a_broken_effect_says_why_and_draws_nothing() {
    let ctx = settled();
    init(&render_state());
    set(
        &ctx,
        Some("missing.wgsl"),
        true,
        PathBuf::from("/nonexistent"),
    );
    let asked = Instant::now();
    let error = loop {
        if let Some(error) = begin_frame(&ctx) {
            break error;
        }
        assert!(asked.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(error.contains("missing.wgsl"), "{error}");
    frame(&ctx, 0.9, true, true);
    assert_eq!(frame(&ctx, 1.0, true, true), (0, Duration::MAX));
}

/// The app with quota charts over windows, each with a message box or not, and the bottom bar.
fn quota_scene(ui: &egui::Ui, charts: &[(u8, Rect)], windows: &[(Rect, Option<Rect>)]) {
    ui.painter().rect_filled(pane(), 0, BACKGROUND);
    keep_canvas(ui);
    for (number, chart) in charts {
        ui.painter().rect_filled(*chart, 6, PILL);
        mark_quota(ui, *number, *chart, 6);
    }
    let bar = Rect::from_min_max(pos2(0.0, 292.0), pos2(480.0, 300.0));
    mark(ui, Kind::StatusBar, bar, 0, false);
    for (n, (window, input)) in windows.iter().enumerate() {
        egui::Area::new(egui::Id::unique(("window", n)))
            .fixed_pos(window.min)
            .show(ui.ctx(), |ui| {
                ui.set_clip_rect(*window);
                ui.set_min_size(window.size());
                ui.painter().rect_filled(*window, 0, BACKGROUND);
                keep_pane(ui);
                if let Some(input) = input {
                    ui.painter().rect_filled(*input, 14, PILL);
                    mark(ui, Kind::MessageBox, *input, 14, false);
                }
            });
    }
    end_canvas(ui.ctx());
}

const CHART: Rect = Rect {
    min: pos2(20.0, 6.0),
    max: pos2(160.0, 32.0),
};
/// A chat under it.
const CHAT: (Rect, Option<Rect>) = (
    Rect {
        min: pos2(0.0, 40.0),
        max: pos2(480.0, 290.0),
    },
    Some(Rect {
        min: pos2(12.0, 220.0),
        max: pos2(468.0, 288.0),
    }),
);

/// The scene as the GPU draws it `time` seconds into the first drop.
fn picture(source: &str, time: f64) -> image::RgbaImage {
    picture_of(source, time, &[(0, CHART)], &[CHAT])
}

fn picture_of(
    source: &str,
    time: f64,
    charts: &[(u8, Rect)],
    windows: &[(Rect, Option<Rect>)],
) -> image::RgbaImage {
    let time = time + blood_run(Kind::Quota, 1).0;
    let (charts, windows) = (charts.to_vec(), windows.to_vec());
    let red = Color32::from_rgb(220, 31, 58);
    COLORS.set(Some([red, red, Color32::WHITE, BACKGROUND]));
    let render_state = render_state();
    install(&egui::Context::default(), &render_state, source);
    let renderer = egui_kittest::wgpu::WgpuTestRenderer::from_render_state(render_state);
    let mut harness = egui_kittest::Harness::builder()
        .with_size(SIZE)
        .renderer(renderer)
        .build_ui(move |ui| {
            // The harness turns animations off, and effects with them.
            ui.ctx().all_styles_mut(|s| s.animation_time = 0.1);
            ui.ctx().input_mut(|i| i.time = time);
            begin_frame(ui.ctx());
            quota_scene(ui, &charts, &windows);
        });
    harness.run_steps(3);
    let image = harness.render().unwrap();
    if let Some(dir) = std::env::var_os("XADE_EFFECT_PICTURES") {
        let name = format!("{}-{time}.png", source.replace(':', "-"));
        image.save(PathBuf::from(dir).join(name)).unwrap();
    }
    image
}

const FROM_QUOTA: f32 = 3.7;
const FROM_SESSION: f32 = 9.1;

/// The moments the drops let go in the run `cycle`: `let_go` of `blood.wgsl`.
fn let_go(cycle: f32, place: f32) -> [f64; 3] {
    let hash = |y: f32| {
        let (x, y) = ((cycle * 123.34).fract(), (y * 456.21).fract());
        let d = x * (x + 45.32) + y * (y + 45.32);
        f64::from((d * (x + y)).fract())
    };
    let first = 2.6 + 1.4 * hash(place + 17.9);
    let second = first + 1.5 + 1.5 * hash(place + 23.1);
    [first, second, second + 1.5 + 1.5 * hash(place + 31.7)]
}

/// When Blood's run `turn` begins on `kind`, and its number there.
fn blood_run(kind: Kind, turn: u64) -> (f64, f32) {
    let blood = program::load(BUILTIN_BLOOD, std::path::Path::new("")).unwrap();
    let host = blood.on.iter().find(|h| h.kind == kind).unwrap();
    let Pace::Every { every, lasts } = host.pace else {
        panic!("{:?}", host.pace);
    };
    let own = Clock::new(kind, 0, 0);
    (own.start(turn, every, lasts), own.cycle(turn))
}

/// The rows between the chart and the box where the picture is clearly red.
fn red_rows(image: &image::RgbaImage) -> Vec<u32> {
    let red = |y: &u32| {
        (0..image.width()).any(|x| {
            let [r, g, b, _] = image.get_pixel(x, *y).0;
            r > 110 && r > g.saturating_mul(3) && r > b.saturating_mul(2)
        })
    };
    (0..image.height()).filter(red).collect()
}

#[test]
fn a_drop_falls_from_the_quota_and_splashes_on_the_box() {
    let [first, _, last] = let_go(blood_run(Kind::Quota, 1).1, FROM_QUOTA);
    // It hangs from the chart, growing, for most of the time before it lands.
    for time in [1.3, first - 0.1] {
        let hanging = red_rows(&picture(BUILTIN_BLOOD, time));
        assert!(hanging.iter().all(|y| (24..55).contains(y)), "{hanging:?}");
        assert!(!hanging.is_empty());
    }
    let falling = red_rows(&picture(BUILTIN_BLOOD, first + 0.45));
    assert!(falling.iter().any(|y| (90..200).contains(y)), "{falling:?}");
    // The last drop, with no other behind it.
    let splashing = red_rows(&picture(BUILTIN_BLOOD, last + 0.8));
    // It splashes up from the top border, well clear of it.
    assert!(splashing.contains(&219), "{splashing:?}");
    assert!(splashing.iter().any(|y| *y < 200), "{splashing:?}");
    // Under the chart the last of it dries up.
    let (above, splashing): (Vec<_>, Vec<_>) = splashing.into_iter().partition(|y| *y < 55);
    assert!(!above.is_empty());
    // It lands behind the box and never covers what is typed in it.
    assert!(
        splashing.iter().all(|y| (150..=221).contains(y)),
        "{splashing:?}"
    );
}

#[test]
fn the_blood_gathers_and_runs_off_the_nearer_side() {
    // Red in the gap beside the box: left of it, and right of it.
    let beside = |image: &image::RgbaImage| {
        let red = |xs: std::ops::Range<u32>| {
            xs.into_iter().any(|x| {
                (236..280).any(|y| {
                    let [r, g, ..] = image.get_pixel(x, y).0;
                    r > 110 && g < 60
                })
            })
        };
        (red(2..12), red(469..478))
    };
    // The red on the top border of the box: how much, and its middle.
    let puddle = |image: &image::RgbaImage| {
        let red: Vec<u32> = (0..480)
            .flat_map(|x| (205..220).map(move |y| (x, y)))
            .filter(|(x, y)| {
                let [r, g, ..] = image.get_pixel(*x, *y).0;
                r > 110 && g < 60
            })
            .map(|(x, _)| x)
            .collect();
        let count = red.len() as u32;
        (count, red.iter().sum::<u32>() / count.max(1))
    };
    // Every drop makes it larger, and it stays where they land until the last one.
    let [_, second, last] = let_go(blood_run(Kind::Quota, 1).1, FROM_QUOTA);
    let [one, two, full] = [second + 0.6, last + 0.6, last + 1.6].map(|time| {
        let image = picture(BUILTIN_BLOOD, time);
        assert_eq!(beside(&image), (false, false), "{time}");
        puddle(&image)
    });
    assert!(
        one.0 > 20 && two.0 > one.0 && full.0 > two.0,
        "{one:?} {two:?} {full:?}"
    );
    assert!(one.1.abs_diff(full.1) <= 2, "{one:?} {full:?}");
    picture(BUILTIN_BLOOD, last + 3.6);
    // At the corner it gathers again, into a heavier and heavier drop, before it falls.
    let at_corner = |time: f64| {
        let image = picture(BUILTIN_BLOOD, time);
        let red = |x: u32, y: u32| {
            let [r, g, ..] = image.get_pixel(x, y).0;
            r > 110 && g < 60
        };
        let lowest = (205..288).filter(|y| (2..12).any(|x| red(x, *y))).max();
        let count = (2..30)
            .flat_map(|x| (205..288).map(move |y| (x, y)))
            .filter(|(x, y)| red(*x, *y))
            .count();
        (count, lowest.unwrap_or(0))
    };
    let [arrived, heavy] = [last + 5.4, last + 7.6].map(at_corner);
    assert!(heavy.0 * 10 > arrived.0 * 13, "{arrived:?} {heavy:?}");
    assert!(heavy.1 < 260, "still at the corner: {heavy:?}");
    // The chart is on the left, so that is the way it goes.
    assert_eq!(beside(&picture(BUILTIN_BLOOD, last + 9.0)), (true, false));
    assert!(red_rows(&picture(BUILTIN_BLOOD, last + 9.9)).is_empty());
}

/// Red anywhere in `at`.
fn red_in(image: &image::RgbaImage, at: Rect) -> bool {
    image.enumerate_pixels().any(|(x, y, p)| {
        p[0] > 110 && p[1] < 60 && at.contains(pos2(x as f32 + 0.5, y as f32 + 0.5))
    })
}

#[test]
fn with_no_message_box_under_it_the_drop_falls_on_the_bottom_bar() {
    let [first, ..] = let_go(blood_run(Kind::Quota, 1).1, FROM_QUOTA);
    let chart = Rect::from_min_size(pos2(320.0, 6.0), vec2(140.0, 26.0));
    let above_bar = Rect::from_min_max(pos2(320.0, 270.0), pos2(480.0, 293.0));
    // The chat was moved away from under it, or there is no window at all.
    let moved = (
        Rect::from_min_max(pos2(0.0, 40.0), pos2(300.0, 290.0)),
        Some(Rect::from_min_max(pos2(12.0, 220.0), pos2(288.0, 288.0))),
    );
    for windows in [&[moved][..], &[]] {
        let at = |time| picture_of(BUILTIN_BLOOD, time, &[(0, chart)], windows);
        let falling = red_rows(&at(first + 0.45));
        assert!(falling.iter().any(|y| (90..220).contains(y)), "{falling:?}");
        let splashing = at(first + 0.8);
        assert!(red_in(&splashing, above_bar));
        assert!(!red_in(
            &splashing,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(290.0, 293.0))
        ));
    }
    // A window with no box hides the drop behind it.
    let plain = (CHAT.0, None);
    let hidden = picture_of(BUILTIN_BLOOD, first + 0.45, &[(0, chart)], &[plain]);
    assert!(red_rows(&hidden).iter().all(|y| *y < 55));
}

#[test]
fn a_drop_lands_in_the_front_window_whose_box_it_can_reach() {
    let pane_of = |rect: Rect, input: Option<Rect>| Pane {
        place: Place {
            layer: egui::LayerId::background(),
            at: egui::layers::ShapeIdx(0),
            clip: rect,
        },
        parts: Vec::from_iter(input.map(|rect| Surface {
            kind: Kind::MessageBox,
            rect,
            radius: 14.0,
            active: false,
        })),
    };
    let chat = pane_of(CHAT.0, CHAT.1);
    let lands = |panes: &[&Pane]| lands_in(CHART, panes);
    assert_eq!(lands(&[]), None);
    assert_eq!(lands(&[&chat]), Some(0));
    // Behind an editor over the top half, and hidden under one over the box.
    let over =
        |from: f32, to: f32| pane_of(Rect::from_min_max(pos2(0.0, from), pos2(480.0, to)), None);
    assert_eq!(lands(&[&over(40.0, 150.0), &chat]), Some(1));
    assert_eq!(lands(&[&over(150.0, 290.0), &chat]), None);
    assert_eq!(lands(&[&chat, &over(150.0, 290.0)]), Some(0));
    // Barely under it, and right below it.
    let input = |min, max| Some(Rect::from_min_max(min, max));
    let aside = pane_of(CHAT.0, input(pos2(140.0, 220.0), pos2(400.0, 280.0)));
    assert_eq!(lands(&[&aside]), None);
    let close = pane_of(CHAT.0, input(pos2(12.0, 60.0), pos2(400.0, 100.0)));
    assert_eq!(lands(&[&close]), None);
}

#[test]
fn every_quota_chart_drips_on_its_own() {
    let ctx = settled();
    install(&ctx, &render_state(), BUILTIN_BLOOD);
    let second = Rect::from_min_size(pos2(200.0, 6.0), vec2(140.0, 26.0));
    let run = |time: f64, charts: &[(u8, Rect)]| {
        let input = egui::RawInput {
            screen_rect: Some(pane()),
            time: Some(time),
            focused: true,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            begin_frame(ui.ctx());
            quota_scene(ui, charts, &[CHAT]);
        });
        output.textures_delta.clear();
        ENGINE.with_borrow(|e| [0, 2].map(|n| e.run_of(Kind::Quota, n).map(|r| (r.time, r.cycle))))
    };
    let both = [(0, CHART), (2, second)];
    let (mut only, mut together) = ([0, 0], 0);
    run(0.0, &both);
    for step in 0..2000 {
        match run(f64::from(step), &both) {
            [Some(a), Some(b)] => {
                together += 1;
                assert!((a.0 - b.0).abs() > 0.001 && a.1 != b.1, "{a:?} {b:?}");
            }
            [Some(_), None] => only[0] += 1,
            [None, Some(_)] => only[1] += 1,
            [None, None] => {}
        }
    }
    assert!(
        only.iter().all(|n| *n > 200) && together > 50,
        "{only:?} {together}"
    );
    // One that goes away takes its clock with it, and the other keeps its own.
    run(2000.0, &both[1..]);
    let alone: Vec<_> = (2001..2200)
        .map(|t| run(f64::from(t), &both[1..]))
        .collect();
    assert!(alone.iter().all(|r| r[0].is_none()) && alone.iter().any(|r| r[1].is_some()));

    // Both are drawn, each under its own chart.
    let own = Clock::new(Kind::Quota, 2, 0);
    let runs = |turn| own.start(turn, 48.0, 20.0) - blood_run(Kind::Quota, 1).0;
    let start = (0..9).map(runs).find(|at| *at > 0.0).unwrap();
    let image = picture_of(BUILTIN_BLOOD, start + 2.4, &both, &[CHAT]);
    assert!(red_in(
        &image,
        Rect::from_min_max(pos2(200.0, 32.0), pos2(340.0, 50.0))
    ));
    let gone = picture_of(BUILTIN_BLOOD, start + 2.4, &both[..1], &[CHAT]);
    assert!(!red_in(
        &gone,
        Rect::from_min_max(pos2(200.0, 32.0), pos2(340.0, 50.0))
    ));
}

#[test]
fn the_look_of_a_theme_does_not_change_between_two_drops() {
    let resting = picture(BUILTIN_BLOOD, 20.5);
    assert_eq!(resting.get_pixel(240, 120).0, BACKGROUND.to_array());
    assert!(red_rows(&resting).is_empty());
}

/// The sidebar with a selected session over another one, and the bar under it, `time` seconds in.
fn sidebar_picture(time: f64, selected: bool) -> image::RgbaImage {
    let time = time + blood_run(Kind::Sidebar, 1).0;
    let red = Color32::from_rgb(220, 31, 58);
    COLORS.set(Some([red, red, Color32::WHITE, BACKGROUND]));
    let render_state = render_state();
    install(&egui::Context::default(), &render_state, BUILTIN_BLOOD);
    let renderer = egui_kittest::wgpu::WgpuTestRenderer::from_render_state(render_state);
    let mut harness = egui_kittest::Harness::builder()
        .with_size(SIZE)
        .renderer(renderer)
        .build_ui(move |ui| {
            ui.ctx().all_styles_mut(|s| s.animation_time = 0.1);
            ui.ctx().input_mut(|i| i.time = time);
            begin_frame(ui.ctx());
            ui.painter().rect_filled(pane(), 0, BACKGROUND);
            let bar = Rect::from_min_max(pos2(0.0, 270.0), pos2(480.0, 300.0));
            mark(ui, Kind::StatusBar, bar, 0, false);
            let side = Rect::from_min_max(pos2(10.0, 4.0), pos2(260.0, 266.0));
            let layer = begin(ui, Kind::Sidebar, side, 14);
            // More rows than an effect can see, the selected one last.
            for _ in 0..40 {
                let other = Rect::from_min_size(pos2(24.0, 100.0), vec2(220.0, 1.0));
                mark(ui, Kind::Session, other, 8, false);
            }
            let row = Rect::from_min_size(pos2(24.0, 40.0), vec2(220.0, 42.0));
            ui.painter().rect_filled(row, 8, PILL);
            mark(ui, Kind::Session, row, 8, selected);
            end(ui, layer);
        });
    harness.run_steps(2);
    let image = harness.render().unwrap();
    if let Some(dir) = std::env::var_os("XADE_EFFECT_PICTURES") {
        let name = format!("side-{time}-{selected}.png");
        image.save(PathBuf::from(dir).join(name)).unwrap();
    }
    image
}

#[test]
fn blood_gathers_under_the_selected_session_and_drips_on_the_bottom_bar() {
    let under = |y: &u32| (82..100).contains(y);
    let [first, second, _] = let_go(blood_run(Kind::Sidebar, 1).1, FROM_SESSION);
    // It gathers, more and more, with nothing falling yet.
    let [little, much] = [1.0, first - 0.1].map(|time| {
        let rows = red_rows(&sidebar_picture(time, true));
        assert!(!rows.is_empty() && rows.iter().all(under), "{rows:?}");
        rows.len()
    });
    assert!(much > little + 3, "{little} {much}");
    let falling = red_rows(&sidebar_picture(first + 0.45, true));
    assert!(
        falling.iter().any(|y| (120..230).contains(y)),
        "{falling:?}"
    );
    // It lands on the bar, past the end of the sidebar, and splashes up without covering it.
    let splashing = red_rows(&sidebar_picture(first + 0.8, true));
    assert!(splashing.contains(&268), "{splashing:?}");
    assert!(
        splashing.iter().any(|y| (225..255).contains(y)),
        "{splashing:?}"
    );
    assert!(splashing.iter().all(|y| *y <= 271), "{splashing:?}");
    sidebar_picture(second - 0.1, true);
    // All gone at the end, and nothing without a selected session.
    assert!(red_rows(&sidebar_picture(12.9, true)).is_empty());
    assert!(red_rows(&sidebar_picture(first - 0.1, false)).is_empty());
}

#[test]
fn an_effect_that_is_off_or_broken_can_still_be_read() {
    let dir = tempfile::tempdir().unwrap();
    let broken = "fn effect(p: vec2f) -> vec4f { return honey(p); }";
    std::fs::write(dir.path().join("mine.wgsl"), broken).unwrap();
    let ctx = settled();
    init(&render_state());
    let read = |source: &str, shown: bool| {
        set(&ctx, Some(source), shown, dir.path().to_path_buf());
        let asked = Instant::now();
        let mut warned = None;
        while ENGINE.with_borrow(|e| e.pending.is_some()) {
            warned = warned.or(begin_frame(&ctx));
            assert!(asked.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(5));
        }
        (current().unwrap(), warned)
    };
    let (off, _) = read(BUILTIN_BLOOD, false);
    assert_eq!(off.code.as_deref(), Some(BLOOD));
    assert!(!off.shown && off.problem.is_none());
    assert_eq!(frame(&ctx, 1.0, true, true).0, 0);
    let (mine, warned) = read("mine.wgsl", true);
    assert_eq!(mine.code.as_deref(), Some(broken));
    assert!(mine.problem.unwrap().contains("honey"));
    assert!(warned.is_some());
    let (hidden, warned) = read("mine.wgsl", false);
    assert!(hidden.problem.is_some() && warned.is_none());
}

#[test]
fn the_surface_drawn_on_is_found_like_the_others() {
    let ctx = settled();
    let code = "// @on window\n// @needs window tab\nfn effect(p: vec2f) -> vec4f { return vec4f(find_surface(WINDOW, true).kind); }";
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mine.wgsl");
    std::fs::write(&path, code).unwrap();
    install(&ctx, &render_state(), path.to_str().unwrap());
    assert_eq!(frame(&ctx, 1.0, true, true).0, 1);
}

/// The stars behind the app, with or without a panel over the middle that paints its own part.
fn sky(panel: bool) -> image::RgbaImage {
    COLORS.set(Some([
        Color32::GOLD,
        Color32::RED,
        Color32::WHITE,
        BACKGROUND,
    ]));
    let render_state = render_state();
    install(&egui::Context::default(), &render_state, "builtin:stars");
    let renderer = egui_kittest::wgpu::WgpuTestRenderer::from_render_state(render_state);
    let mut harness = egui_kittest::Harness::builder()
        .with_size(SIZE)
        .renderer(renderer)
        .build_ui(move |ui| {
            ui.ctx().all_styles_mut(|s| s.animation_time = 0.1);
            ui.ctx().input_mut(|i| i.time = 1.0);
            begin_frame(ui.ctx());
            assert!(behind());
            let region = |rect: Rect| {
                ui.painter().rect_filled(rect, 0, BACKGROUND);
                paint_behind(ui, rect, 0);
            };
            region(pane());
            if panel {
                region(Rect::from_min_max(pos2(100.0, 50.0), pos2(400.0, 250.0)));
            }
        });
    harness.run_steps(2);
    let image = harness.render().unwrap();
    if let Some(dir) = std::env::var_os("XADE_EFFECT_PICTURES") {
        image
            .save(PathBuf::from(dir).join(format!("sky-{panel}.png")))
            .unwrap();
    }
    image
}

#[test]
fn the_sky_behind_the_app_joins_up_across_its_panels() {
    let whole = sky(false);
    let lit = |image: &image::RgbaImage| image.pixels().filter(|p| p[0] > 60).count();
    assert!(lit(&whole) > 40, "{}", lit(&whole));
    // Never so bright that text over it is lost.
    assert!(whole.pixels().all(|p| p[0] < 225));
    assert!(whole == sky(true), "a seam where the panel is");
}

#[test]
fn an_effect_that_never_stops_stands_still_in_the_background() {
    let ctx = settled();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mine.wgsl");
    let code = "// @on window\nfn effect(p: vec2f) -> vec4f { return vec4f(1.0); }";
    std::fs::write(&path, code).unwrap();
    install(&ctx, &render_state(), path.to_str().unwrap());
    let clock = || ENGINE.with_borrow(|e| e.run(Kind::Window).unwrap().time);
    frame(&ctx, 1.0, true, true);
    let (drawn, wait) = frame(&ctx, 1.1, true, true);
    assert!(drawn == 1 && wait <= STEADY_FRAME, "{wait:?}");
    let moved = clock();
    assert!(moved > 0.05);
    // Still there, asking for no frames.
    frame(&ctx, 1.2, false, true);
    assert_eq!(frame(&ctx, 60.0, false, true), (1, Duration::MAX));
    assert_eq!(clock(), moved);
    // It goes on from where it was.
    frame(&ctx, 90.0, true, true);
    assert!(clock() - moved <= 0.26, "{} {moved}", clock());
}

/// When every drop of the first two hours lets go.
fn drops(kind: Kind, place: f32) -> Vec<f64> {
    (0..)
        .map(|turn| blood_run(kind, turn))
        .take_while(|(start, _)| *start < 7200.0)
        .flat_map(|(start, cycle)| let_go(cycle, place).map(|at| start + at))
        .collect()
}

#[test]
fn the_quota_and_the_session_drip_with_no_shared_rhythm() {
    let quota = drops(Kind::Quota, FROM_QUOTA);
    let session = drops(Kind::Sidebar, FROM_SESSION);
    let nearest = |at: f64| {
        let apart = session.iter().map(|other| (at - other).abs());
        apart.fold(f64::MAX, f64::min)
    };
    // As rarely together as chance has it: 0.6 of the 34 seconds that hold three drops.
    let together = quota.iter().filter(|at| nearest(**at) < 0.3).count();
    let share = together as f64 / quota.len() as f64;
    assert!(share < 0.1, "{share}");
    // Most of the time one drips while the other rests.
    let alone = quota.iter().filter(|at| nearest(**at) > 4.0).count();
    assert!(alone * 2 > quota.len(), "{alone} of {}", quota.len());
    // Whole runs do not follow each other at a fixed distance either.
    let waits: Vec<f64> = (0..100)
        .map(|n| blood_run(Kind::Quota, n + 1).0 - blood_run(Kind::Quota, n).0)
        .collect();
    let (least, most) = waits
        .iter()
        .fold((f64::MAX, 0.0), |(a, b), w| (w.min(a), w.max(b)));
    assert!(least < 34.0 && most > 62.0, "{least} {most}");
    // Every puddle has run off, and every session dried, before its run ends.
    for cycle in 0..1024 {
        assert!(let_go(cycle as f32, FROM_QUOTA)[2] + 0.65 + 1.6 + 7.5 <= 20.0);
        assert!(let_go(cycle as f32, FROM_SESSION)[2] + 2.5 <= 13.0);
    }
}

#[test]
fn every_surface_has_a_clock_of_its_own_whatever_the_effect_says() {
    let ctx = settled();
    let dir = tempfile::tempdir().unwrap();
    // The same words for all of them: never stopping, always running, and now and then.
    for every in ["", "// @every 20 20\n", "// @every 20 19.9\n"] {
        let code = format!("// @on window sidebar background\n{every}fn effect(p: vec2f) -> vec4f {{ return vec4f(1.0); }}");
        let path = dir.path().join(format!("mine{}.wgsl", every.len()));
        std::fs::write(&path, code).unwrap();
        install(&ctx, &render_state(), path.to_str().unwrap());
        for now in [100.0, 150.0, 207.0] {
            frame(&ctx, now, true, true);
            let times: Vec<f32> =
                ENGINE.with_borrow(|e| e.runs.iter().map(|(.., run)| run.time).collect());
            assert!(times.len() >= 2, "{times:?}");
            for (n, a) in times.iter().enumerate() {
                assert!(
                    times[..n].iter().all(|b| (a - b).abs() > 0.5),
                    "{every} {now}: {times:?}"
                );
            }
        }
    }
}

/// Code that does `n` splashes for every pixel.
fn heavy(n: usize) -> String {
    let work: String = (0..n)
        .map(|i| format!("v += splash(p, p + {i}.0, fx.time + {i}.1, 1.0, v);"))
        .collect();
    format!("fn effect(p: vec2f) -> vec4f {{ var v = 0.0; {work} return vec4f(v * 0.01); }}")
}

#[test]
fn an_effect_too_slow_for_the_computer_is_refused() {
    let rs = render_state();
    if rs.adapter.get_info().device_type == wgpu::DeviceType::Cpu {
        return;
    }
    let verdict = |code: &str, screen: (egui::Vec2, f32)| {
        let checked = program::check(code).unwrap();
        let pipeline = gpu::compile(
            &rs.device,
            rs.target_format,
            &checked.wgsl,
            Default::default(),
        )
        .unwrap();
        let format = rs.target_format;
        budget::try_on(
            &rs.device,
            &rs.queue,
            format,
            &pipeline,
            &checked.on,
            screen,
        )
    };
    // As large a screen as it takes for any graphics card to be slow.
    let problem = verdict(&heavy(8), (vec2(16_000.0, 16_000.0), 1.0)).unwrap_err();
    assert!(problem.contains("too slow"), "{problem}");
    assert_eq!(verdict(BLOOD, (vec2(1280.0, 800.0), 1.0)), Ok(1_024_000.0));
}

/// One too slow in full is drawn with fewer pixels, down to a limit, rather than refused.
/// Closing a second device there stops everything the app draws.
#[test]
fn an_effect_opens_no_second_device_with_opengl() {
    assert!(gpu::may_open_another(wgpu::Backend::Gl).is_err());
    for backend in [
        wgpu::Backend::Vulkan,
        wgpu::Backend::Metal,
        wgpu::Backend::Dx12,
    ] {
        assert!(gpu::may_open_another(backend).is_ok(), "{backend:?}");
    }
}

#[test]
fn a_slow_computer_draws_the_background_with_fewer_pixels() {
    let screen = vec2(3337.0, 1397.0);
    assert_eq!(gpu::behind_scale(screen, 2.0, f32::INFINITY), 2.0);
    let least = gpu::least_pixels(screen, 2.0);
    assert_eq!(least, 6_000_000.0);
    let scale = gpu::behind_scale(screen, 2.0, least);
    assert!((1.1..1.2).contains(&scale), "{scale}");
    // A small screen is never drawn with less than it has.
    let laptop = vec2(1280.0, 800.0);
    let least = gpu::least_pixels(laptop, 1.0);
    assert_eq!(gpu::behind_scale(laptop, 1.0, least), 1.0);
}

/// Run by hand for the numbers: `-- --ignored --nocapture effects_on_this_computer`.
#[test]
#[ignore = "measures this computer"]
fn effects_on_this_computer() {
    let rs = render_state();
    let load = |name: &str, code: &str| {
        let checked = program::check_named(name, code).unwrap();
        let pictures = pictures(name, checked.reads_providers).unwrap();
        let started = Instant::now();
        let pipeline = gpu::compile(&rs.device, rs.target_format, &checked.wgsl, pictures).unwrap();
        let format = rs.target_format;
        // A 6.7K ultrawide.
        let screen = (vec2(3337.0, 1397.0), 2.0);
        let slow = budget::try_on(
            &rs.device,
            &rs.queue,
            format,
            &pipeline,
            &checked.on,
            screen,
        );
        (started.elapsed(), slow)
    };
    let stars = program::read("builtin:stars", std::path::Path::new("")).unwrap();
    let circuit = program::read(BUILTIN_CIRCUIT, std::path::Path::new("")).unwrap();
    for (name, code) in [
        (BUILTIN_CIRCUIT, &circuit[..]),
        ("blood", BLOOD),
        ("stars", &stars),
        ("heaviest", &heavy(12)),
    ] {
        println!("{name}: {:?}", load(name, code));
    }
    // What the UI thread does for a frame, while another thread loads effects or not.
    let send = || {
        let started = Instant::now();
        let encoder = rs.device.create_command_encoder(&Default::default());
        rs.queue.submit([encoder.finish()]);
        started.elapsed()
    };
    let longest = |loading: bool| {
        std::thread::scope(|scope| {
            let work = scope.spawn(|| {
                if loading {
                    let _ = load("heavy", &heavy(11));
                } else {
                    std::thread::sleep(Duration::from_millis(400));
                }
            });
            let mut longest = Duration::ZERO;
            while !work.is_finished() {
                longest = longest.max(send());
                std::thread::sleep(Duration::from_millis(2));
            }
            longest
        })
    };
    println!(
        "longest send: idle {:?}, loading {:?}",
        longest(false),
        longest(true)
    );
}

/// What any theme may write: a disc beside the sidebar with a line that leaves it.
const FITTED: &str = "// @on background
fn effect(p: vec2f) -> vec4f {
    let side = find_surface(SIDEBAR, true);
    let f = fit(p, vec2f(side.max.x, fx.host.max.y * 0.5), vec2f(0.2, 0.0), 0.3);
    let x = stretch(f.p.x, f.after.x, 4.0);
    let on = length(f.p) < 1.0 || (x > 0.0 && x < 4.2 && abs(f.p.y) < 0.1);
    return vec4f(fx.accent.rgb, select(0.0, 1.0, on));
}";

#[test]
fn a_fitted_effect_adapts_to_the_window() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fitted.wgsl");
    std::fs::write(&path, FITTED).unwrap();
    adapts(path.to_str().unwrap());
}

#[test]
fn the_heart_adapts_to_the_window() {
    adapts(BUILTIN_BLOOD);
}

/// It fits in any window, beside a sidebar of any width, and what leaves it crosses all of it.
fn adapts(effect: &str) {
    let red = Color32::from_rgb(220, 31, 58);
    COLORS.set(Some([red, red, Color32::WHITE, BACKGROUND]));
    for (size, sidebar) in [
        (vec2(2400.0, 1000.0), 276.0),
        (vec2(1280.0, 800.0), 60.0),
        (vec2(1600.0, 500.0), 276.0),
        (vec2(700.0, 1000.0), 230.0),
        (vec2(520.0, 420.0), 200.0),
    ] {
        let rs = render_state();
        install(&egui::Context::default(), &rs, effect);
        let renderer = egui_kittest::wgpu::WgpuTestRenderer::from_render_state(rs);
        let mut harness = egui_kittest::Harness::builder()
            .with_size(size)
            .renderer(renderer)
            .build_ui(move |ui| {
                ui.ctx().all_styles_mut(|s| s.animation_time = 0.1);
                ENGINE.with_borrow_mut(|e| e.sidebar = None);
                begin_frame(ui.ctx());
                ENGINE.with_borrow_mut(|e| e.fade = 1.0);
                let all = Rect::from_min_size(egui::Pos2::ZERO, size);
                ui.painter().rect_filled(all, 0, BACKGROUND);
                let bar = Rect::from_min_max(pos2(12.0, 48.0), pos2(sidebar, size.y - 30.0));
                mark_sidebar(bar, 14);
                paint_behind(ui, all, 0);
            });
        harness.run_steps(3);
        let image = harness.render().unwrap();
        let reds = |xs: std::ops::Range<f32>, least: u8| {
            image
                .enumerate_pixels()
                .filter(|(x, _, p)| xs.contains(&(*x as f32)) && p[0] > least)
                .count()
        };
        assert!(reds(0.0..size.x, 90) > 500, "nothing at {size}");
        // Only its thin ends may leave the window on the left.
        let lost = reds(0.0..3.0, 90) as f32 / (3.0 * size.y);
        assert!(lost < 0.03, "cut off at {size}: {lost}");
        assert!(reds(size.x - 20.0..size.x, 20) > 20, "too short at {size}");
    }
}

#[test]
fn what_is_behind_glides_after_the_sidebar() {
    let ctx = settled();
    install(&ctx, &render_state(), "builtin:stars");
    let mut now = 1.0;
    let mut edge = |right: f32| {
        now += 1.0 / 60.0;
        let input = egui::RawInput {
            screen_rect: Some(pane()),
            time: Some(now),
            focused: true,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            begin_frame(ui.ctx());
            mark_sidebar(Rect::from_min_max(pos2(0.0, 0.0), pos2(right, 300.0)), 9);
        });
        output.textures_delta.clear();
        ENGINE.with_borrow(|e| e.sidebar.map(|s| s.rect.max.x))
    };
    for _ in 0..3 {
        edge(200.0);
    }
    assert_eq!(edge(200.0), Some(200.0));
    edge(50.0);
    let after = edge(50.0).unwrap();
    assert!((60.0..199.0).contains(&after), "{after}");
    for _ in 0..90 {
        edge(50.0);
    }
    assert_eq!(edge(50.0), Some(50.0));
}

/// wgpu waits for the device to rest before it sets up a resized window, and fails when another
/// thread keeps sending it work. That once closed the app as it started.
#[test]
fn loading_an_effect_sends_nothing_over_the_apps_device() {
    let rs = render_state();
    let ctx = egui::Context::default();
    init(&rs);
    ALLOW_SLOW.set(false);
    set(&ctx, Some(BUILTIN_BLOOD), true, PathBuf::new());
    ALLOW_SLOW.set(true);
    let asked = Instant::now();
    let mut waits = 0;
    while ENGINE.with_borrow(|e| e.pending.is_some()) {
        let rest = rs.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        assert!(rest.is_queue_empty(), "busy after {waits} waits");
        waits += 1;
        begin_frame(&ctx);
        assert!(asked.elapsed() < Duration::from_secs(30), "never loaded");
    }
    assert!(waits > 50, "{waits}");
}

/// Effects compile for the app's device off the UI thread, as that takes longer than a frame. An
/// error the UI thread causes meanwhile must still reach the app, not the scopes of the compiler.
#[test]
fn compiling_off_the_ui_thread_hides_no_error_of_the_ui_thread() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let rs = render_state();
    let seen = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&seen);
    rs.device
        .on_uncaptured_error(Arc::new(move |_: wgpu::Error| {
            count.fetch_add(1, Ordering::SeqCst);
        }));
    let code = program::check(BLOOD).unwrap().wgsl;
    let mut caused = 0;
    std::thread::scope(|scope| {
        let compile =
            || gpu::compile(&rs.device, rs.target_format, &code, Default::default()).map(drop);
        let loads: Vec<_> = (0..3).map(|_| scope.spawn(compile)).collect();
        while loads.iter().any(|l| !l.is_finished()) {
            let _ = rs.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: u64::MAX,
                usage: wgpu::BufferUsages::UNIFORM,
                mapped_at_creation: false,
            });
            caused += 1;
        }
        for load in loads {
            assert_eq!(load.join().unwrap(), Ok(()));
        }
    });
    assert!(caused > 20, "{caused}");
    assert_eq!(seen.load(Ordering::SeqCst), caused);
}
