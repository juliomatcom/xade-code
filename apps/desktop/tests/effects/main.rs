//! Theme effects over the real app: they move behind the content of the chat and the sidebar, and
//! leave everything as it was once they rest.
//!
//! Its own test program, as the theme's colors belong to the whole process and the flows of `e2e`
//! change them while these look at pixels.

#![allow(clippy::unwrap_used)]

use std::sync::{PoisonError, RwLock};
use std::time::{Duration, Instant};

use egui::{Key, Modifiers};
use egui_kittest::kittest::{NodeT, Queryable};
use image::RgbaImage;

#[allow(dead_code)]
#[path = "../e2e/fake_provider.rs"]
mod fake_provider;
#[allow(dead_code)]
#[path = "../e2e/support.rs"]
mod support;

use support::Xade;

/// Never spent by a test that passes.
const LIMIT: Duration = Duration::from_secs(40);

/// Held by every test; one that times effects, sets other colors or shows a
/// picture wants it alone.
static GPU: RwLock<()> = RwLock::new(());

/// The Blood theme with this effect and no picture.
fn start(effect: &str) -> Xade {
    start_with(&format!(r#"{{"background_image":null,"effect":{effect}}}"#))
}

fn start_with(theme: &str) -> Xade {
    start_sized(theme, [1280.0, 800.0])
}

fn start_sized(theme: &str, size: [f32; 2]) -> Xade {
    xade::allow_slow_effects();
    let settings = format!(r#"{{"theme_mode":"blood","theme_blood":{theme}}}"#);
    Xade::start_prepared_rendered_with_settings(
        &[("README.md", "hello")],
        size,
        egui::Theme::Dark,
        &settings,
        |_| {},
    )
}

/// The app as drawn now.
fn picture(x: &mut Xade, name: &str) -> RgbaImage {
    let image = x.ui.render().unwrap();
    save(&image, name);
    image
}

/// Keeps `image` in `XADE_EFFECT_PICTURES`, when that is set, to look at.
fn save(image: &RgbaImage, name: &str) {
    if let Some(dir) = std::env::var_os("XADE_EFFECT_PICTURES") {
        image
            .save(std::path::Path::new(&dir).join(format!("{name}.png")))
            .unwrap();
    }
}

/// Where `moving` turned much redder than `still`, as (x, y).
fn reddened(still: &RgbaImage, moving: &RgbaImage) -> Vec<(u32, u32)> {
    still
        .enumerate_pixels()
        .zip(moving.pixels())
        .filter(|((_, _, a), b)| b[0] > a[0].saturating_add(60) && b[0] > b[1].saturating_mul(2))
        .map(|((x, y, _), _)| (x, y))
        .collect()
}

/// Lets effects move: the test harness starts with animations off.
fn animate(x: &Xade, on: bool) {
    let time = if on { 0.1 } else { 0.0 };
    x.ui.ctx.all_styles_mut(|s| s.animation_time = time);
}

#[test]
fn blood_drips_from_the_quota_chart_onto_the_message_box() {
    let _shared = GPU.read().unwrap_or_else(PoisonError::into_inner);
    // Without the heart, which is as red and behind all of it.
    let blood = include_str!("../../../../assets/effects/blood.wgsl");
    let drips: String = blood
        .lines()
        .filter(|l| !l.starts_with("// @on background") && !l.starts_with("// @replaces"))
        .fold(String::new(), |all, line| all + line + "\n");
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("drips.wgsl");
    std::fs::write(&file, drips).unwrap();
    let mut x = start(&serde_json::to_string(&file).unwrap());
    x.write(fake_provider::QUOTA_PROMPT);
    x.press(Modifiers::NONE, Key::Enter);
    x.settle();
    let still = picture(&mut x, "app-still");
    let input =
        x.ui.get_all_by_role(egui::accesskit::Role::MultilineTextInput)
            .next()
            .unwrap()
            .rect();
    animate(&x, true);
    let (mut fell, mut splashed, mut ran_off) = (false, false, false);
    // Under the selected session, and on the app's bottom bar.
    let (mut gathered, mut dripped) = (false, false);
    // A quarter of a second of the app's clock per step. The effect compiles off the UI thread,
    // so on a busy machine the first runs may pass before it is ready.
    let started = Instant::now();
    while !(fell && splashed && ran_off && gathered && dripped) && started.elapsed() < LIMIT {
        std::thread::sleep(Duration::from_millis(5));
        x.ui.step();
        let moving = x.ui.render().unwrap();
        let (side, red): (Vec<_>, Vec<_>) = reddened(&still, &moving)
            .into_iter()
            .partition(|(px, _)| *px < 280);
        if !gathered && side.iter().filter(|(_, y)| (195..215).contains(y)).count() > 40 {
            gathered = true;
            save(&moving, "app-session");
        }
        if !dripped && side.iter().filter(|(_, y)| (730..772).contains(y)).count() > 40 {
            dripped = true;
            save(&moving, "app-bar");
        }
        // The text box itself is never touched.
        assert!(
            !red.iter()
                .any(|(px, py)| input.contains(egui::pos2(*px as f32, *py as f32))),
            "red over the text box"
        );
        let above = |from: f32, to: f32| {
            red.iter()
                .any(|(_, y)| (input.top() - from..input.top() - to).contains(&(*y as f32)))
        };
        if !fell && above(500.0, 120.0) {
            fell = true;
            save(&moving, "app-falling");
        }
        // Down the right side of the box, the nearer one, which is a little wider than the text in it.
        let beside = |(px, py): &(u32, u32)| {
            (*px as f32) > input.right() + 13.0 && *py as f32 > input.top() + 10.0
        };
        if !ran_off && red.iter().filter(|at| beside(at)).count() > 8 {
            ran_off = true;
            save(&moving, "app-run-off");
        }
        if !splashed && above(60.0, 10.0) && !above(500.0, 120.0) {
            splashed = true;
            save(&moving, "app-splash");
        }
    }
    assert!(
        fell && splashed && ran_off && gathered && dripped,
        "fell: {fell}, splashed: {splashed}, ran off: {ran_off}, gathered: {gathered}, dripped: {dripped}"
    );
    // Without animations it is the same app as before.
    animate(&x, false);
    x.settle();
    let after = picture(&mut x, "app-after");
    assert!(reddened(&still, &after).is_empty());
}

#[test]
fn the_heart_beats_in_place_of_the_picture() {
    // Alone, as whether a picture shows is the whole process's.
    let _alone = GPU.write().unwrap_or_else(PoisonError::into_inner);
    // No halo: its red would pass for the picture's veins.
    let mut x = start_with(r#"{"message_box_glow":false}"#);
    x.write("say hello");
    x.press(Modifiers::NONE, Key::Enter);
    x.settle();
    // The picture loads off the UI thread.
    let started = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(20));
        x.ui.step();
        let image = x.ui.render().unwrap();
        let veins = |(x, y, p): &(u32, u32, &image::Rgba<u8>)| {
            (700..1250).contains(x) && (280..600).contains(y) && p[0] > p[1] + 8
        };
        if image.enumerate_pixels().filter(veins).count() > 200 {
            break;
        }
        assert!(started.elapsed() < LIMIT, "no picture");
    }
    // Once it has faded in.
    x.ui.run_steps(8);
    x.settle();
    let still = picture(&mut x, "heart-still");
    let input =
        x.ui.get_all_by_role(egui::accesskit::Role::MultilineTextInput)
            .next()
            .unwrap()
            .rect();
    animate(&x, true);
    let count = |all: &[(u32, u32)], xs: std::ops::Range<u32>, ys: std::ops::Range<u32>| {
        all.iter()
            .filter(|(x, y)| xs.contains(x) && ys.contains(y))
            .count()
    };
    let started = Instant::now();
    let (mut shown, mut first) = (0, None::<RgbaImage>);
    loop {
        std::thread::sleep(Duration::from_millis(5));
        x.ui.step();
        let moving = x.ui.render().unwrap();
        let red = reddened(&still, &moving);
        assert_eq!(
            count(
                &red,
                input.left() as u32..input.right() as u32,
                input.top() as u32..input.bottom() as u32
            ),
            0,
            "red over the text box"
        );
        // On both sides of the line between the sidebar and the chat.
        if count(&red, 100..270, 250..600) > 500 && count(&red, 290..600, 250..600) > 500 {
            shown += 1;
        }
        // Well after it has faded in.
        if shown == 12 {
            save(&moving, "heart");
            // Nothing is left of the picture's own veins, far from the heart.
            let tint = |p: &image::Rgba<u8>| p[0].saturating_sub(p[1]);
            let was: Vec<_> = still
                .enumerate_pixels()
                .filter(|(x, y, p)| {
                    // Short of the red border of the panel.
                    (700..1250).contains(x) && (280..600).contains(y) && tint(p) > 8
                })
                .collect();
            // The heart's own veins may cross the same places, in other colors.
            let left = was
                .iter()
                .filter(|(x, y, p)| {
                    let now = moving.get_pixel(*x, *y);
                    (0..3).all(|c| p[c].abs_diff(now[c]) < 2)
                })
                .count();
            assert!(
                left * 5 < was.len(),
                "the picture is still there: {left} of {}",
                was.len()
            );
            first = Some(moving);
        } else if let Some(first) = &first {
            // The beat travels down the veins at the far side.
            let changed = first
                .enumerate_pixels()
                .zip(moving.pixels())
                .filter(|((x, y, a), b)| *x > 700 && *y < 620 && a[0].abs_diff(b[0]) > 10)
                .count();
            if changed > 500 {
                save(&moving, "heart-later");
                break;
            }
        }
        assert!(started.elapsed() < LIMIT, "no heart: {shown}");
    }
    animate(&x, false);
    x.settle();
    let after = picture(&mut x, "heart-after");
    assert!(reddened(&still, &after).is_empty());
}

/// A theme can take the boxes behind messages away and color the user's own.
#[test]
fn a_theme_removes_the_message_containers() {
    // Alone, as the colors it sets are the whole process's.
    let _alone = GPU.write().unwrap_or_else(PoisonError::into_inner);
    // How much of the user's box shows, and where their text starts, in colors nothing else has.
    let drawn = |containers: &str| {
        let mut x = start_with(&format!(
            r##"{{"background_image":null,"effect":null,"bg_hover":"#0000c8","text_user":"#00ff00"{containers}}}"##
        ));
        x.write("say hello");
        x.press(Modifiers::NONE, Key::Enter);
        x.settle();
        let image = picture(&mut x, "containers");
        let input_rect =
            x.ui.get_all_by_role(egui::accesskit::Role::MultilineTextInput)
                .next()
                .unwrap()
                .rect();
        // The messages, below the title of the chat.
        let chat = image.enumerate_pixels();
        let chat = chat.filter(|(x, y, _)| *x > 290 && (130..620).contains(y));
        let (mut boxed, mut text, mut right) = (0, None, 0);
        let (mut top, mut bottom) = (u32::MAX, 0);
        for (x, y, p) in chat {
            if p[2] > 150 && p[0] < 40 && p[1] < 40 {
                boxed += 1;
                right = right.max(x);
            }
            if p[1] > 200 && p[0] < 60 {
                text = Some(text.map_or(x, |left: u32| left.min(x)));
                (top, bottom) = (top.min(y), bottom.max(y));
            }
        }
        assert!(bottom - top < 20, "more than one line: {top} to {bottom}");
        if boxed > 0 {
            // Messages and the message box, which has a margin, end at the same place.
            let input = input_rect.right() + 14.0;
            assert!((right as f32 - input).abs() < 6.0, "{right} {input}");
        }
        (boxed, text.unwrap())
    };
    let (boxed, left) = drawn(r#","message_containers":true"#);
    assert!(boxed > 1000 && left > 1000, "{boxed} {left}");
    // As Blood is: no box, and a short message still lies on the right.
    let (boxed, left) = drawn("");
    assert!(boxed == 0 && left > 1000, "{boxed} {left}");
}

/// Without its box, only its place tells that a message is the user's: a short one lies on the
/// right, also with a badge, over several lines and in a team.
#[test]
fn short_messages_without_containers_lie_on_the_right() {
    // Alone, as the colors it sets are the whole process's.
    let _alone = GPU.write().unwrap_or_else(PoisonError::into_inner);
    let theme = r##"{"background_image":null,"effect":null,"text_user":"#00ff00"}"##;
    // Where every line of the user's text ends, from the top.
    let ends = |x: &mut Xade, name: &str| {
        let image = picture(x, name);
        let green = |p: &image::Rgba<u8>| p[1] > 150 && p[0] < 60 && p[2] < 60;
        let mut ends: Vec<u32> = Vec::new();
        let mut last = 0;
        for y in 130..700 {
            let row = (290..1260).filter(|x| green(image.get_pixel(*x, y)));
            let Some(end) = row.max() else { continue };
            match ends.last_mut() {
                Some(line) if y < last + 4 => *line = end.max(*line),
                _ => ends.push(end),
            }
            last = y;
        }
        ends
    };
    // Tall enough for all of it: a message that is scrolled past the top dissolves.
    let mut x = start_sized(theme, [1280.0, 900.0]);
    // Answered over a second and a half, so the next two wait in the queue.
    x.write(fake_provider::RATE_PROMPT);
    x.press(Modifiers::NONE, Key::Enter);
    x.settle();
    x.write("make the buttons follow the theme");
    x.press(Modifiers::NONE, Key::Enter);
    x.settle();
    x.write("- one\n- two\n- three");
    x.press(Modifiers::NONE, Key::Enter);
    x.settle();
    let stop = xade::i18n::EN.chat.composer_stop;
    x.wait_for("all three turns", |ui| {
        ui.query_all_by_label_contains("Echo: - one")
            .next()
            .is_some()
            && ui.query_by_label(stop).is_none()
    });
    x.settle();
    let single = ends(&mut x, "right-single");
    // The last one shows two of its lines; the button under them is not in the user's color.
    assert_eq!(single.len(), 4, "{single:?}");
    assert!(single.iter().all(|end| *end > 1000), "{single:?}");

    let w = &xade::i18n::EN.windows;
    let mut x = start_with(theme);
    x.ui.get_by_label(w.top_multi).click();
    x.settle();
    x.ui.get_by_label(w.mm_start).click();
    x.wait_for("the team", |ui| {
        ui.query_by_label(w.multi_tab_team).is_some()
    });
    x.write_where(w.multi_tab_team, "say hello");
    x.press(Modifiers::COMMAND, Key::Enter);
    x.settle();
    // The models then answer each other, which scrolls the message out of sight: go back up.
    let started = Instant::now();
    let mut team = Vec::new();
    while team.is_empty() && started.elapsed() < LIMIT {
        std::thread::sleep(Duration::from_millis(20));
        x.ui.event(egui::Event::PointerMoved(egui::pos2(780.0, 350.0)));
        x.ui.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, 10_000.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        });
        x.settle();
        team = ends(&mut x, "right-team");
    }
    assert_eq!(team.len(), 1, "{team:?}");
    assert!(team[0] > 1000, "{team:?}");
}

/// The room for the pictures of a message counts wherever they are named: on a line of their own,
/// which is no heading, and on a line that is still folded away.
#[test]
fn messages_with_pictures_without_containers_lie_on_the_right() {
    // Alone, as the colors it sets are the whole process's.
    let _alone = GPU.write().unwrap_or_else(PoisonError::into_inner);
    let theme = r##"{"background_image":null,"effect":null,"text_user":"#00ff00"}"##;
    for (name, text) in [
        ("pictures-short", "look\n#gone.png here"),
        ("pictures-folded", "look\nhere\n#gone.png and here"),
    ] {
        let mut x = start_with(theme);
        x.write(text);
        x.press(Modifiers::NONE, Key::Enter);
        x.settle();
        let image = picture(&mut x, name);
        let left = image
            .enumerate_pixels()
            .filter(|(x, y, p)| {
                *x > 290 && (130..620).contains(y) && p[1] > 150 && p[0] < 60 && p[2] < 60
            })
            .map(|(x, _, _)| x)
            .min()
            .unwrap();
        // As wide as the pictures: not the whole column, and not only the few words.
        assert!((700..900).contains(&left), "{name}: {left}");
    }
}

/// Abyss has no boxes behind its messages, and no shade: only their text covers the picture.
#[test]
fn nothing_darkens_the_picture_of_abyss_behind_messages() {
    // Alone, as the colors it sets are the whole process's.
    let _alone = GPU.write().unwrap_or_else(PoisonError::into_inner);
    let size = [1280.0, 800.0];
    let dark = egui::Theme::Dark;
    let settings = r#"{"theme_mode":"abyss"}"#;
    let mut x = Xade::start_prepared_rendered_with_settings(&[], size, dark, settings, |_| {});
    let stop = xade::i18n::EN.chat.composer_stop;
    let send = |x: &mut Xade, text: &str| {
        x.write(text);
        x.press(Modifiers::NONE, Key::Enter);
        let reply = format!("Echo: {text}");
        x.wait_for("the reply", |ui| {
            let mut replies = ui.query_all_by_label_contains(&reply);
            replies.next().is_some() && ui.query_by_label(stop).is_none()
        });
        x.settle();
    };
    // Only the first one is answered with a note.
    x.write("hello");
    x.press(Modifiers::NONE, Key::Enter);
    x.settle();
    send(&mut x, "one");
    // The picture is loaded off the UI thread and fades in: until it no longer changes.
    let started = Instant::now();
    let mut before = picture(&mut x, "abyss-before");
    loop {
        std::thread::sleep(Duration::from_millis(100));
        x.settle();
        let next = picture(&mut x, "abyss-before");
        // Inside the jellyfish in the middle.
        let shown = next.get_pixel(775, 415)[1] > 60;
        if shown && next == before {
            break;
        }
        before = next;
        assert!(started.elapsed() < LIMIT, "no picture");
    }
    send(&mut x, "two");
    let after = picture(&mut x, "abyss-after");
    // Below the messages that were there already, beside the icon of the model, which has dark parts.
    let (mut lit, mut darker) = (0, 0);
    for (x, y, was) in before.enumerate_pixels() {
        if !(330..1240).contains(&x) || !(440..600).contains(&y) {
            continue;
        }
        let sum = |p: &image::Rgba<u8>| p.0[..3].iter().map(|c| i32::from(*c)).sum::<i32>();
        let change = sum(after.get_pixel(x, y)) - sum(was);
        lit += u32::from(change > 100);
        darker += u32::from(change < -6);
    }
    assert!(lit > 200, "no message: {lit}");
    assert_eq!(darker, 0, "a shade behind the messages");
}

/// The selected buttons of the bars take their color from the theme in `settings.json`.
#[test]
fn a_theme_colors_the_selected_buttons() {
    // Alone, as the colors it sets are the whole process's.
    let _alone = GPU.write().unwrap_or_else(PoisonError::into_inner);
    let colored = |own: &str| {
        let theme = format!(r#"{{"background_image":null,"effect":null{own}}}"#);
        let mut x = start_with(&theme);
        x.settle();
        let image = picture(&mut x, "buttons");
        // Session, Workspace and, in the sidebar, Sessions.
        [(195..290, 8..36), (610..730, 8..36), (24..120, 60..86)].map(|(xs, ys)| {
            let all = image.enumerate_pixels();
            all.filter(|(x, y, p)| xs.contains(x) && ys.contains(y) && p.0 == [0, 0, 200, 255])
                .count()
        })
    };
    let own = colored(r##","bg_button_selected":"#0000c8""##);
    assert!(own.iter().all(|n| *n > 500), "{own:?}");
    assert_eq!(colored(""), [0; 3]);
}

/// A terminal lets the heart through as it did the picture, also in a theme with no picture.
#[test]
fn the_heart_shows_through_a_terminal() {
    // Alone, as whether a picture shows is the whole process's.
    let _alone = GPU.write().unwrap_or_else(PoisonError::into_inner);
    for (name, theme, through) in [
        ("terminal", "{}", 40),
        ("terminal-plain", r#"{"background_image":null}"#, 40),
        ("terminal-solid", "{}", 0),
    ] {
        xade::allow_slow_effects();
        let settings = format!(
            r#"{{"theme_mode":"blood","theme_blood":{theme},"terminal_shell":"/bin/sh","terminal_transparency":{through}}}"#
        );
        let size = [1280.0, 800.0];
        let dark = egui::Theme::Dark;
        let mut x = Xade::start_prepared_rendered_with_settings(&[], size, dark, &settings, |_| {});
        x.press(Modifiers::COMMAND | Modifiers::SHIFT, Key::T);
        x.wait_for("the shell", |ui| {
            let screens = ui.state().terminal_screens();
            screens.first().is_some_and(|(pid, _)| pid.is_some())
        });
        x.settle();
        animate(&x, true);
        // Beside the sidebar, below the prompt: the right half of the heart.
        let heart = |image: &RgbaImage| {
            let at = |x: &u32, y: &u32| (300..500).contains(x) && (280..560).contains(y);
            let red = image.enumerate_pixels();
            red.filter(|(x, y, p)| at(x, y) && p[0] > p[1] + 40).count()
        };
        // The sidebar shows the other half, whatever the terminal does.
        let beats = |image: &RgbaImage| {
            let at = |x: &u32, y: &u32| (100..270).contains(x) && (280..560).contains(y);
            let red = image.enumerate_pixels();
            red.filter(|(x, y, p)| at(x, y) && p[0] > p[1] + 60).count() > 1500
        };
        let started = Instant::now();
        let mut steps = 0;
        // Until it has faded in, and a little more.
        while steps < 15 {
            std::thread::sleep(Duration::from_millis(5));
            x.ui.step();
            if beats(&x.ui.render().unwrap()) {
                steps += 1;
            }
            assert!(started.elapsed() < LIMIT, "{name}: no heart");
        }
        let seen = heart(&picture(&mut x, name));
        if through == 0 {
            assert_eq!(seen, 0, "{name}");
        } else {
            assert!(seen > 1500, "{name}: {seen}");
        }
    }
}

#[test]
fn embers_rise_in_the_sidebar_only() {
    let _shared = GPU.read().unwrap_or_else(PoisonError::into_inner);
    let mut x = start(r#""builtin:embers""#);
    x.settle();
    let still = picture(&mut x, "embers-still");
    animate(&x, true);
    let mut seen = 0;
    let started = Instant::now();
    while started.elapsed() < LIMIT {
        std::thread::sleep(Duration::from_millis(5));
        x.ui.step();
        let moving = x.ui.render().unwrap();
        let red = reddened(&still, &moving);
        seen = seen.max(red.len());
        assert!(red.iter().all(|(px, _)| *px < 520), "embers in the chat");
        if seen > 15 {
            save(&moving, "embers");
            break;
        }
    }
    assert!(seen > 15, "no embers: {seen}");
}

#[test]
fn stars_show_behind_the_whole_app_but_not_the_message_box() {
    let _shared = GPU.read().unwrap_or_else(PoisonError::into_inner);
    let mut x = start(r#""builtin:stars""#);
    x.settle();
    let still = picture(&mut x, "stars-still");
    let input =
        x.ui.get_all_by_role(egui::accesskit::Role::MultilineTextInput)
            .next()
            .unwrap()
            .rect();
    animate(&x, true);
    // Bars, sidebar and chat, by where they are in the window.
    let regions = [
        ("top bar", 780.0..1160.0, 0.0..44.0),
        ("sidebar", 20.0..270.0, 220.0..760.0),
        ("chat", 300.0..1250.0, 380.0..620.0),
        ("bottom bar", 250.0..1180.0, 774.0..800.0),
    ];
    let started = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(5));
        x.ui.step();
        let moving = x.ui.render().unwrap();
        let brighter: Vec<(f32, f32)> = still
            .enumerate_pixels()
            .zip(moving.pixels())
            .filter(|((_, _, a), b)| b[1] > a[1].saturating_add(25))
            .map(|((x, y, _), _)| (x as f32, y as f32))
            .collect();
        assert!(
            !brighter
                .iter()
                .any(|(px, py)| input.contains(egui::pos2(*px, *py))),
            "stars over the text box"
        );
        let missing: Vec<&str> = regions
            .iter()
            .filter(|(_, xs, ys)| {
                !brighter
                    .iter()
                    .any(|(x, y)| xs.contains(x) && ys.contains(y))
            })
            .map(|(name, ..)| *name)
            .collect();
        if missing.is_empty() {
            save(&moving, "stars");
            break;
        }
        assert!(started.elapsed() < LIMIT, "no stars in {missing:?}");
    }
}

/// Effects are timed on the user's screen, and one too slow for it is not shown: no animation at
/// all. Blood once was, on a large screen. Run by hand, with a graphics card that draws with Vulkan:
/// `cargo test -p xade --test effects --locked -- --ignored blood_moves_on_a_large_screen`
#[test]
#[ignore = "times an effect on a real graphics card"]
fn blood_moves_on_a_large_screen() {
    // Alone, as the others keep the graphics card busy.
    let _alone = GPU.write().unwrap_or_else(PoisonError::into_inner);
    let settings = &xade::i18n::EN.settings;
    let mut x = Xade::start_prepared_rendered_with_settings(
        &[],
        [1280.0, 800.0],
        egui::Theme::Dark,
        r#"{"theme_mode":"blood","animations_3d":false}"#,
        |_| {},
    );
    x.ui.set_pixels_per_point(2.0);
    let screen = x.ui.input_mut().viewports.entry(egui::ViewportId::ROOT);
    screen.or_default().monitor_size = Some(egui::vec2(3337.0, 1397.0));
    x.settle();
    // Turned on in Settings.
    x.ui.get_by_label(xade::icons::SETTINGS).click();
    x.settle();
    x.type_text("animations_3d");
    x.ui.get_by_label(settings.sm_enabled).click();
    x.settle();
    x.ui.get_by_label(settings.sm_save).click();
    x.settle();
    let still = x.ui.render().unwrap();
    animate(&x, true);
    let refused = (settings.effect_failed)("");
    let started = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(5));
        x.ui.step();
        let why = x.ui.query_all_by_label_contains(refused.trim()).next();
        assert!(why.is_none(), "{:?}", why.unwrap().accesskit_node().value());
        if reddened(&still, &x.ui.render().unwrap()).len() > 5000 {
            break;
        }
        assert!(started.elapsed() < LIMIT, "nothing moves");
    }
}

/// The app over the Circuit theme's scene, told a steady load and two providers.
#[test]
fn circuit_shows_the_computer_behind_a_readable_app() {
    let _alone = GPU.write().unwrap_or_else(PoisonError::into_inner);
    xade::allow_slow_effects();
    let start = |load: f32| {
        let cores = (0..16).map(|n| load * (0.6 + 0.03 * n as f32)).collect();
        let claude = Some((true, Some(load)));
        xade::pretend_effect_data(
            cores,
            [load; 3],
            [claude, None, Some((false, None)), None, None, None],
        );
        let mut x = Xade::start_prepared_rendered_with_settings(
            &[("README.md", "hello")],
            [1440.0, 900.0],
            egui::Theme::Dark,
            r#"{"theme_mode":"circuit"}"#,
            |_| {},
        );
        x.write("How busy is this computer?");
        x.press(Modifiers::NONE, Key::Enter);
        x.settle();
        x
    };
    let mut shown = Vec::new();
    for (load, name) in [(0.35, "circuit-calm"), (1.0, "circuit-busy")] {
        let mut x = start(load);
        animate(&x, true);
        // Right of the board, where only the live scene has something: Claude's server.
        let server = |image: &RgbaImage| {
            let part = (1340..1420).flat_map(|px| (330..400).map(move |py| (px, py)));
            let lit =
                part.filter(|(px, py)| image.get_pixel(*px, *py).0[..3].iter().any(|c| *c > 45));
            lit.count() > 500
        };
        let started = Instant::now();
        while !server(&x.ui.render().unwrap()) {
            assert!(started.elapsed() < LIMIT, "{name} never showed");
            std::thread::sleep(Duration::from_millis(5));
            x.ui.step();
        }
        // Until every value has settled.
        for _ in 0..40 {
            x.ui.step();
        }
        let moving = x.ui.render().unwrap();
        save(&moving, name);
        shown.push(moving);
    }
    // A part at full load is red, one at rest is not.
    let red = |image: &RgbaImage| {
        let red = image.pixels().filter(|p| p[0] > 70 && p[1] < p[0] / 2);
        red.count()
    };
    assert!(red(&shown[1]) > red(&shown[0]) + 2000);
}
