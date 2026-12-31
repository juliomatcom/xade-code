//! Unit tests of `editor`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

#[test]
fn selected_lines_are_one_based_and_skip_a_trailing_line_start() {
    let text = "one\ntwo\nthree\n";
    assert_eq!(selected_lines(text, 2, 2), None);
    assert_eq!(selected_lines(text, 0, 3), Some((1, 1)));
    assert_eq!(selected_lines(text, 2, 6), Some((1, 2)));
    assert_eq!(
        selected_lines(text, 0, 8),
        Some((1, 2)),
        "ends at the start of line 3"
    );
    assert_eq!(selected_lines(text, 4, 14), Some((2, 3)));
}

#[test]
fn ide_context_names_the_file_and_the_selection() {
    let p = Path::new("/w/src/a.rs");
    let plain = ide_context(p, None);
    assert!(plain.starts_with("<ide_opened_file>"), "{plain}");
    assert!(
        plain.contains("/w/src/a.rs") && !plain.contains("selected"),
        "{plain}"
    );
    assert!(ide_context(p, Some((3, 3))).contains("Line 3 is selected"));
    assert!(ide_context(p, Some((3, 9))).contains("Lines 3 to 9 are selected"));
}

#[test]
fn scratch_editors_are_named_language_typed_and_deduplicated_by_find() {
    let mut ed = Editors::default();
    let text = "echo one\necho two";
    let id = ed.create_scratch("script.sh".into(), text.into());
    let vm = ed.map.get(&id).unwrap();
    assert_eq!(vm.title(), "script.sh");
    assert!(vm.path.is_none());
    assert!(!vm.dirty);
    assert_eq!(vm.language(), "sh");
    assert!(!vm.is_markdown());
    assert_eq!(super::highlight::syntax_token(vm.syntax_path()), "sh");
    assert_eq!(ed.find_scratch("script.sh", text), Some(id));
    assert_eq!(ed.find_scratch("script.sh", "echo changed"), None);
    assert_eq!(ed.find_scratch("other.sh", text), None);
    // Once edited, the open scratch no longer holds that script.
    ed.map.get_mut(&id).unwrap().text.push('\n');
    assert_eq!(ed.find_scratch("script.sh", text), None);
}

#[test]
fn the_last_focused_editor_with_a_file_supplies_the_context() {
    let mut eds = Editors::default();
    assert_eq!(eds.ide_context(), None);
    let a = eds.create(Some(PathBuf::from("/w/a.rs")), String::new());
    let untitled = eds.create(None, String::new());
    eds.last_focused = Some(a);
    eds.map.get_mut(&a).unwrap().selection = Some((2, 4));
    let tag = eds.ide_context().unwrap();
    assert!(
        tag.contains("/w/a.rs") && tag.contains("Lines 2 to 4"),
        "{tag}"
    );
    eds.last_focused = Some(untitled);
    assert_eq!(eds.ide_context(), None, "no path to name");
    eds.map.remove(&a);
    eds.last_focused = Some(a);
    assert_eq!(eds.ide_context(), None, "closed");
}

fn frames(vm: &mut EditorVm, n: usize) {
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let mut cache = CommonMarkCache::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0));
    for _ in 0..n {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        ctx.run_ui(input, |ui| {
            show(ui, vm, &mut cache, MARKED);
        })
        .drop_without_applying_deltas();
    }
}

/// Whitespace marks on, no wrap.
const MARKED: TextOptions = TextOptions {
    show_whitespace: true,
    word_wrap: false,
    insert_spaces: true,
    tab_size: 2,
};

/// Draws `vm` in a window `width` wide and returns the right edge of every text drawn and
/// the most rows any one text takes.
fn drawn_text(vm: &mut EditorVm, width: f32, options: TextOptions) -> (f32, usize) {
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let mut cache = CommonMarkCache::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 700.0));
    let mut found = (0.0_f32, 0);
    for _ in 0..3 {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        ctx.run_ui(input, |ui| {
            show(ui, vm, &mut cache, options);
            found = ui.ctx().graphics(|g| {
                let mut found = (0.0_f32, 0);
                for c in g
                    .get(ui.layer_id())
                    .into_iter()
                    .flat_map(|l| l.all_entries())
                {
                    if let egui::Shape::Text(t) = &c.shape {
                        // A right-aligned label (the header badge) anchors at its right end.
                        let drawn = t.galley.rect.translate(t.pos.to_vec2());
                        found.0 = found.0.max(drawn.right());
                        found.1 = found.1.max(t.galley.rows.len());
                    }
                }
                found
            });
        })
        .drop_without_applying_deltas();
    }
    found
}

/// One long line between two short ones.
fn with_a_long_line(ed: &mut Editors) -> EditorId {
    let long = "word ".repeat(100);
    ed.create(
        Some(PathBuf::from("/tmp/xade-nope/long.txt")),
        format!("first\n{long}\nlast"),
    )
}

#[test]
fn long_lines_wrap_inside_the_window_unless_wrapping_is_off() {
    let mut ed = Editors::default();
    let id = with_a_long_line(&mut ed);
    let vm = ed.map.get_mut(&id).unwrap();
    let wrapped = TextOptions {
        word_wrap: true,
        ..MARKED
    };
    let (right, rows) = drawn_text(vm, 600.0, wrapped);
    assert!(right <= 600.0 && rows > 3, "{rows} rows up to x = {right}");
    // Rows break between words.
    let galley = vm.text_galley.galley.as_ref().unwrap();
    let ends_in_a_space =
        |row: &egui::epaint::text::PlacedRow| row.glyphs.last().is_some_and(|g| g.chr == ' ');
    assert!(ends_in_a_space(&galley.rows[1]), "a word was cut");
    let (right, rows) = drawn_text(vm, 600.0, MARKED);
    assert!(right > 600.0 && rows == 3, "{rows} rows up to x = {right}");
}

#[test]
fn wrapped_line_numbers_sit_on_the_first_row_of_their_line() {
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let mut ed = Editors::default();
    let id = with_a_long_line(&mut ed);
    let vm = ed.map.get_mut(&id).unwrap();
    let mut cache = CommonMarkCache::default();
    let options = TextOptions {
        word_wrap: true,
        ..TextOptions::default()
    };
    let mut frame = |vm: &mut EditorVm, width: f32| {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 700.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        ctx.run_ui(input, |ui| {
            show(ui, vm, &mut cache, options);
        })
        .drop_without_applying_deltas();
        let text = Arc::clone(vm.text_galley.galley.as_ref().unwrap());
        let numbers = Arc::clone(&vm.gutter.wrapped.as_ref().unwrap().2);
        (text, numbers)
    };
    let check = |text: &egui::Galley, numbers: &egui::Galley| {
        assert_eq!(numbers.rows.len(), text.rows.len());
        let lines: Vec<&str> = numbers.text().split('\n').collect();
        assert_eq!((lines[0], lines[1]), (" 1", " 2"));
        assert!(lines[2..lines.len() - 1].iter().all(|l| l.is_empty()));
        assert_eq!(lines.last(), Some(&" 3"));
        for (n, t) in numbers.rows.iter().zip(&text.rows) {
            assert!((n.pos.y - t.pos.y).abs() < 1.0, "out of step");
        }
    };
    frame(vm, 600.0);
    let (wide_text, wide_numbers) = frame(vm, 600.0);
    check(&wide_text, &wide_numbers);
    let (_, again) = frame(vm, 600.0);
    assert!(Arc::ptr_eq(&wide_numbers, &again), "rebuilt for nothing");
    // A narrower window wraps into more rows, and the numbers follow.
    let (text, numbers) = frame(vm, 320.0);
    assert!(text.rows.len() > wide_text.rows.len());
    check(&text, &numbers);
    // Word wrap never builds the full unwrapped gutter galley.
    assert!(vm.gutter.galley.is_none());
}

#[test]
fn a_preview_table_wraps_inside_the_window() {
    let mut ed = Editors::default();
    let id = ed.create(
        Some(PathBuf::from("/tmp/xade-nope/notes.md")),
        crate::chat::rich::markdown::wide_table(),
    );
    let vm = ed.map.get_mut(&id).unwrap();
    vm.preview = true;
    let (right, rows) = drawn_text(vm, 500.0, MARKED);
    assert!(right <= 500.0, "text runs {right}px, past the window");
    assert!(rows > 3, "no sentence wrapped: {rows} rows at most");
}

#[test]
fn every_space_and_tab_is_marked() {
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let text = "  a b  \n\tx\t\n\n  ";
    let marks = std::cell::RefCell::new(Vec::new());
    ctx.run_ui(egui::RawInput::default(), |ui| {
        let font = TextStyle::Monospace.resolve(ui.style());
        let galley =
            ui.fonts_mut(|f| f.layout_no_wrap(text.to_string(), font, egui::Color32::WHITE));
        let mut found = Vec::new();
        for (r, placed) in galley.rows.iter().enumerate() {
            found.extend(whitespace_in(&placed.row).map(|g| (r, g)));
        }
        *marks.borrow_mut() = found;
    })
    .drop_without_applying_deltas();
    // Leading, inner and trailing ones, on text and whitespace-only lines alike.
    assert_eq!(
        marks.into_inner(),
        [
            (0, 0),
            (0, 1),
            (0, 3),
            (0, 5),
            (0, 6),
            (1, 0),
            (1, 2),
            (3, 0),
            (3, 1)
        ]
    );
}

fn long_text() -> String {
    (0..2000)
        .map(|i| format!("line {i}: fn main() {{ let x = {i}; }} // some text\n"))
        .collect()
}

#[test]
fn line_numbers_are_rebuilt_only_when_the_line_count_changes() {
    let mut g = Gutter::default();
    assert_eq!(g.numbers("a\nb\nc", 0), " 1\n 2\n 3");
    let built = g.numbers("a\nb\nc", 0).as_ptr();
    assert_eq!(g.numbers("a\nb\nc", 0).as_ptr(), built, "same revision");
    assert_eq!(
        g.numbers("a\nb\nx", 1).as_ptr(),
        built,
        "edited, same lines"
    );
    assert_eq!(g.numbers("a\nb\nx\nd", 2), " 1\n 2\n 3\n 4");
    // A reload keeps the revision; its other length still recounts.
    assert_eq!(g.numbers("a", 2), " 1");
}

#[test]
fn text_and_gutter_galleys_reuse_across_frames_and_update_on_edit() {
    let ctx = egui::Context::default();
    let mut ed = Editors::default();
    let id = ed.create(
        Some(PathBuf::from("/tmp/xade-nope/a.rs")),
        "fn main() {}\n".into(),
    );
    let vm = ed.map.get_mut(&id).unwrap();
    let mut cache = CommonMarkCache::default();
    let mut frame = |vm: &mut EditorVm| {
        ctx.run_ui(egui::RawInput::default(), |ui| {
            show(ui, vm, &mut cache, TextOptions::default());
        })
        .drop_without_applying_deltas();
    };
    frame(vm);
    let first_text = Arc::clone(vm.text_galley.galley.as_ref().unwrap());
    let first_gutter = Arc::clone(vm.gutter.galley.as_ref().unwrap());
    frame(vm);
    assert!(Arc::ptr_eq(
        &first_text,
        vm.text_galley.galley.as_ref().unwrap()
    ));
    assert!(Arc::ptr_eq(
        &first_gutter,
        vm.gutter.galley.as_ref().unwrap()
    ));

    // Editing invalidates the text galley immediately on the next layout.
    vm.apply_disk_text("fn main() {\n    let x = 1;\n}\n".into(), None);
    frame(vm);
    assert!(!Arc::ptr_eq(
        &first_text,
        vm.text_galley.galley.as_ref().unwrap()
    ));
    assert!(!Arc::ptr_eq(
        &first_gutter,
        vm.gutter.galley.as_ref().unwrap()
    ));
    assert_eq!(
        vm.text_galley.galley.as_ref().unwrap().text(),
        "fn main() {\n    let x = 1;\n}\n"
    );
}

/// egui rebuilds its font atlas the frame after a theme switch; a galley kept from before
/// then draws the wrong glyphs.
#[test]
fn kept_galleys_are_laid_out_again_when_the_font_atlas_is_rebuilt() {
    let ctx = egui::Context::default();
    ctx.set_theme(egui::Theme::Dark);
    let mut ed = Editors::default();
    let id = ed.create(
        Some(PathBuf::from("/tmp/xade-nope/a.md")),
        "# Title\n\ntext\n".into(),
    );
    let vm = ed.map.get_mut(&id).unwrap();
    let mut cache = CommonMarkCache::default();
    let mut frame = |vm: &mut EditorVm, switch_to: Option<egui::Theme>| {
        ctx.run_ui(egui::RawInput::default(), |ui| {
            if let Some(theme) = switch_to {
                ui.ctx().set_theme(theme);
                // The windows drawn after the menu already have the new style.
                ui.set_style(ui.ctx().global_style());
            }
            show(ui, vm, &mut cache, TextOptions::default());
        })
        .drop_without_applying_deltas();
        (
            Arc::clone(vm.text_galley.galley.as_ref().unwrap()),
            Arc::clone(vm.gutter.galley.as_ref().unwrap()),
        )
    };
    frame(vm, None);
    // As from the menu: the theme changes mid-frame, so this frame still has the old atlas.
    let (text, gutter) = frame(vm, Some(egui::Theme::Light));
    let (new_text, new_gutter) = frame(vm, None);
    assert!(!Arc::ptr_eq(&text, &new_text), "stale text galley");
    assert!(!Arc::ptr_eq(&gutter, &new_gutter), "stale gutter galley");
    // Kept again once the atlas is stable.
    let (last_text, last_gutter) = frame(vm, None);
    assert!(Arc::ptr_eq(&new_text, &last_text));
    assert!(Arc::ptr_eq(&new_gutter, &last_gutter));
}

#[test]
fn a_view_switch_waits_until_its_overlay_is_on_screen() {
    let ctx = egui::Context::default();
    let mut ed = Editors::default();
    let id = ed.create(Some(PathBuf::from("/tmp/xade-nope/a.md")), "# T\n".into());
    let vm = ed.map.get_mut(&id).unwrap();
    let mut cache = CommonMarkCache::default();
    let mut frame = |vm: &mut EditorVm| {
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            show(ui, vm, &mut cache, TextOptions::default());
        });
        out.textures_delta.clear();
        out.shapes.iter().any(
            |c| matches!(&c.shape, egui::Shape::Text(t) if t.galley.text() == "Loading preview…"),
        )
    };
    frame(vm);
    // What a click on the header's Preview button leaves behind.
    vm.switching = Some(ctx.cumulative_frame_nr());
    assert!(frame(vm) && !vm.preview, "the overlay comes first");
    assert!(frame(vm) && vm.preview, "then the switch, still covered");
    assert!(!frame(vm) && vm.switching.is_none());
}

#[test]
fn a_large_file_is_highlighted_off_thread_once_per_theme() {
    let ctx = egui::Context::default();
    ctx.set_theme(egui::Theme::Dark);
    let mut ed = Editors::default();
    let text = "# Title\n\nsome **text**\n".repeat(600);
    assert!(text.len() > highlight::INLINE_HIGHLIGHT_BYTES);
    let id = ed.create(Some(PathBuf::from("/tmp/xade-nope/a.md")), text);
    let vm = ed.map.get_mut(&id).unwrap();
    let mut cache = CommonMarkCache::default();
    let mut frame = |vm: &mut EditorVm| {
        let mut job = None;
        ctx.run_ui(egui::RawInput::default(), |ui| {
            job = show(ui, vm, &mut cache, TextOptions::default()).highlight;
        })
        .drop_without_applying_deltas();
        job
    };
    let job = frame(vm).expect("asked for");
    assert!(vm.text_galley.galley.is_none(), "drawn before it is ready");
    assert!(frame(vm).is_none(), "asked for once");
    vm.highlighted(job.run().unwrap());
    assert!(frame(vm).is_none() && vm.text_galley.galley.is_some());
    // Away in the preview long enough for egui to drop its layouts, then back.
    vm.preview = true;
    for _ in 0..3 {
        frame(vm);
    }
    vm.preview = false;
    assert!(frame(vm).is_none(), "highlighted again after the preview");
    // Another theme needs other colors.
    ctx.set_theme(egui::Theme::Light);
    assert!(frame(vm).is_some(), "not asked for in the new theme");
}

#[test]
fn typing_in_a_large_file_stays_interactive_and_updates_incrementally() {
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let mut ed = Editors::default();
    let text = "# Title\n\nsome **text** on a line\n".repeat(400);
    assert!(text.len() > highlight::INLINE_HIGHLIGHT_BYTES);
    let id = ed.create(Some(PathBuf::from("/tmp/xade-nope/big.md")), text);
    let vm = ed.map.get_mut(&id).unwrap();
    let mut cache = CommonMarkCache::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0));

    // Initial highlight off-thread, then draw once.
    let mut initial_job = None;
    ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| {
            initial_job = show(ui, vm, &mut cache, TextOptions::default()).highlight;
        },
    )
    .drop_without_applying_deltas();
    vm.highlighted(initial_job.expect("initial job").run().unwrap());

    // Draw one frame so the TextEdit lays out its rect before clicking to focus it.
    ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| {
            let out = show(ui, vm, &mut cache, TextOptions::default());
            assert!(out.highlight.is_none());
        },
    )
    .drop_without_applying_deltas();

    // Click inside the editor body to focus the text box, then verify normal keystrokes
    // neither trigger a full off-thread reload nor show a loading overlay.
    let click = egui::pos2(200.0, 120.0);
    for pressed in [true, false] {
        let mut input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        input.events.push(egui::Event::PointerMoved(click));
        input.events.push(egui::Event::PointerButton {
            pos: click,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        ctx.run_ui(input, |ui| {
            let out = show(ui, vm, &mut cache, TextOptions::default());
            assert!(out.highlight.is_none());
        })
        .drop_without_applying_deltas();
    }

    for ch in ["x", "y", "z"] {
        let before_len = vm.text.len();
        let mut input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        input.events.push(egui::Event::Text(ch.into()));
        let out = ctx.run_ui(input, |ui| {
            let res = show(ui, vm, &mut cache, TextOptions::default());
            assert!(
                res.highlight.is_none(),
                "ordinary typing should converge inline without a background job"
            );
        });
        let has_overlay = out.shapes.iter().any(
            |c| matches!(&c.shape, egui::Shape::Text(t) if t.galley.text() == "Loading file…"),
        );
        out.drop_without_applying_deltas();
        assert!(!has_overlay, "typing must not show a loading overlay");
        assert_eq!(vm.text.len(), before_len + 1);
        assert!(vm.dirty);
        assert_eq!(vm.text_galley.galley.as_ref().unwrap().text(), vm.text);
    }

    // Opening a multiline fence near the top of a large file stays interactive (no loading
    // overlay); if propagation exceeds the inline budget, the continuation job finishes the
    // tail cleanly.
    let mut cont = None;
    for ch in ["`", "`", "`"] {
        let mut input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        input.events.push(egui::Event::Text(ch.into()));
        let out = ctx.run_ui(input, |ui| {
            let res = show(ui, vm, &mut cache, TextOptions::default());
            if res.highlight.is_some() {
                cont = res.highlight;
            }
        });
        let has_overlay = out.shapes.iter().any(
            |c| matches!(&c.shape, egui::Shape::Text(t) if t.galley.text() == "Loading file…"),
        );
        out.drop_without_applying_deltas();
        assert!(
            !has_overlay,
            "multiline edit must not show a loading overlay"
        );
    }
    if let Some(job) = cont {
        if let Some(done) = job.run() {
            vm.highlighted(done);
        }
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let res = show(ui, vm, &mut cache, TextOptions::default());
                assert!(res.highlight.is_none());
            },
        )
        .drop_without_applying_deltas();
    }
}

/// Keystroke cost while typing into a ~50 KB markdown file; run with `--ignored --nocapture`.
#[test]
#[ignore = "measurement, run on --release"]
fn bench_editor_typing_large_markdown() {
    let path = Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../plans/performance_and_scroll_plan.md"
    ));
    let text = std::fs::read_to_string(path).unwrap_or_else(|_| {
        "# Section\n\nParagraph with **bold** and `code`.\n\n```rust\nfn f() {}\n```\n\n"
            .repeat(700)
    });
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let mut ed = Editors::default();
    let id = ed.create(Some(PathBuf::from("/tmp/xade-nope/plan.md")), text.clone());
    let vm = ed.map.get_mut(&id).unwrap();
    let mut cache = CommonMarkCache::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0));

    // Initial highlight off-thread, then initial layout + click to focus.
    let mut initial_job = None;
    ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| {
            initial_job = show(ui, vm, &mut cache, TextOptions::default()).highlight;
        },
    )
    .drop_without_applying_deltas();
    if let Some(job) = initial_job {
        vm.highlighted(job.run().unwrap());
    }
    let mut step = |events: Vec<egui::Event>| -> Duration {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let t = Instant::now();
        ctx.run_ui(input, |ui| {
            show(ui, vm, &mut cache, TextOptions::default());
        })
        .drop_without_applying_deltas();
        t.elapsed()
    };
    let initial_layout = step(Vec::new());
    let click = egui::pos2(200.0, 120.0);
    step(vec![
        egui::Event::PointerMoved(click),
        egui::Event::PointerButton {
            pos: click,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        },
    ]);
    step(vec![
        egui::Event::PointerMoved(click),
        egui::Event::PointerButton {
            pos: click,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        },
    ]);

    let mut char_times = Vec::new();
    for ch in "hello world".chars() {
        char_times.push(step(vec![egui::Event::Text(ch.to_string())]));
    }
    let enter_time = step(vec![egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }]);
    let mut fence_times = Vec::new();
    for ch in ["`", "`", "`"] {
        fence_times.push(step(vec![egui::Event::Text(ch.into())]));
    }
    char_times.sort();
    let med = char_times[char_times.len() / 2];
    let max = *char_times.last().unwrap();
    println!(
        "typing in {} KB ({} lines): initial_layout={initial_layout:?}, char median={med:?} max={max:?}, enter={enter_time:?}, fence={fence_times:?}",
        text.len() / 1024,
        text.lines().count()
    );
}

/// Frame cost of a 500-line JSON file with whitespace shown; see `crate::bench`.
#[test]
#[ignore = "measurement, run on --release"]
fn bench_editor_500_line_json_whitespace() {
    let mut text = String::from("{\n");
    for i in 0..498 {
        text.push_str(&format!(
            "        \"key_{i}\": {{ \"name\": \"value {i}\", \"n\": {i} }},\n"
        ));
    }
    text.push_str("}\n");
    let mut ed = Editors::default();
    let id = ed.create(Some(PathBuf::from("/tmp/xade-nope/settings.json")), text);
    let vm = ed.map.get_mut(&id).unwrap();
    let mut cache = CommonMarkCache::default();
    crate::bench::frames("editor 500-line json", egui::vec2(900.0, 900.0), |ui| {
        show(ui, vm, &mut cache, MARKED);
    });
}

/// Frame cost of a ~500-line markdown file in Preview (headings, prose, tables, code blocks).
#[test]
#[ignore = "measurement, run on --release"]
fn bench_markdown_preview_500_lines() {
    let mut text = String::from("# Performance Plan\n\n");
    for i in 0..25 {
        text.push_str(&format!(
            "## Section {i}\n\nParagraph {i} describing **important** invariants and `code_span_{i}` details across windows.\n\n\
             - Item A for section {i}\n- Item B with a longer explanation of behavior\n\n\
             | Metric | Before | After |\n|---|---:|---:|\n| Frame {i} | 13.1 ms | 0.11 ms |\n| Scan {i} | 13.3 ms | 0.1 ms |\n\n\
             ```rust\nfn section_{i}(x: usize) -> usize {{\n    let y = x.saturating_add({i});\n    println!(\"val={{y}}\");\n    y\n}}\n```\n\n"
        ));
    }
    let mut ed = Editors::default();
    let id = ed.create(Some(PathBuf::from("/tmp/xade-nope/plan.md")), text);
    let vm = ed.map.get_mut(&id).unwrap();
    vm.preview = true;
    let mut cache = crate::chat::rich::markdown::new_cache();
    let size = egui::vec2(900.0, 900.0);
    crate::bench::frames("markdown preview ~500 lines", size, |ui| {
        show(ui, vm, &mut cache, TextOptions::default());
    });
}

#[test]
fn renders_a_2000_line_file_headless() {
    let mut ed = Editors::default();
    for (name, preview) in [
        ("a.rs", false),
        ("b.md", false),
        ("c.md", true),
        ("d.xyz", false),
        ("e.tsx", false),
        ("Dockerfile", false),
    ] {
        let id = ed.create(
            Some(PathBuf::from(format!("/tmp/xade-nope/{name}"))),
            long_text(),
        );
        let vm = ed.map.get_mut(&id).unwrap();
        vm.preview = preview;
        frames(vm, 3);
    }
    let id = ed.create(None, String::new());
    let vm = ed.map.get_mut(&id).unwrap();
    assert_eq!(vm.title(), "Untitled-1.md");
    vm.disk_changed = true;
    frames(vm, 2);
}

#[test]
fn extended_syntax_set_covers_common_languages() {
    for token in [
        "ts",
        "tsx",
        "toml",
        "swift",
        "kt",
        "Dockerfile",
        "tf",
        "vue",
        "svelte",
        "zig",
        "proto",
    ] {
        assert!(
            SYNTAX.ps.find_syntax_by_extension(token).is_some(),
            "{token}"
        );
    }
}

#[test]
fn close_modal_renders_headless() {
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    for _ in 0..2 {
        ctx.run_pass(egui::RawInput::default(), |ctx| {
            assert!(close_modal(ctx, "a.md").is_none());
        })
        .drop_without_applying_deltas();
    }
}

#[test]
fn atomic_write_replaces_the_file_and_leaves_no_temp() {
    let dir = std::env::temp_dir().join(format!("xade-ed-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.md");
    write_atomic(&path, "one").unwrap();
    write_atomic(&path, "two").unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "two");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    assert!(read_file(&dir.join("missing")).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn check_disk_skips_unchanged_files_reads_clean_ones_and_flags_dirty_ones() {
    let dir = std::env::temp_dir().join(format!("xade-ed-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.md");
    std::fs::write(&path, "one").unwrap();
    let mut ed = Editors::default();
    let id = ed.create(Some(path.clone()), "one".into());
    let vm = ed.map.get_mut(&id).unwrap();
    let job = |vm: &EditorVm| DiskJob {
        id,
        path: path.clone(),
        known: vm.disk_mtime,
        image: false,
        dirty: vm.dirty,
    };
    assert!(check_disk(job(vm)).is_none(), "unchanged mtime");
    vm.disk_mtime = Some(SystemTime::UNIX_EPOCH);
    std::fs::write(&path, "two").unwrap();
    let (got, mtime, change) = check_disk(job(vm)).unwrap();
    assert_eq!(got, id);
    let DiskChange::Text { text } = change else {
        panic!("expected text");
    };
    vm.apply_disk_text(text.unwrap(), Some(mtime));
    assert_eq!(vm.text, "two");
    assert!(!vm.disk_changed && !vm.dirty);
    assert!(check_disk(job(vm)).is_none(), "the new mtime is known");
    vm.dirty = true;
    vm.disk_mtime = Some(SystemTime::UNIX_EPOCH);
    let change = check_disk(job(vm)).unwrap().2;
    assert!(matches!(change, DiskChange::ChangedWhileDirty));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn image_paths_are_recognized_case_insensitively() {
    for name in [
        "a.png", "b.PNG", "c.jpg", "d.JPEG", "e.gif", "f.webp", "g.bmp", "h.ico",
    ] {
        assert!(is_image_path(Path::new(name)), "{name}");
    }
    for name in ["a.rs", "README.md", "Makefile", "diagram.svg", "data.bin"] {
        assert!(!is_image_path(Path::new(name)), "{name}");
    }
}

#[test]
fn read_entry_decodes_raster_formats_and_rejects_bad_or_oversized_images() {
    let dir = std::env::temp_dir().join(format!("xade-img-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();

    let rgba = image::RgbaImage::from_pixel(4, 3, image::Rgba([20, 140, 220, 255]));
    let rgb = image::RgbImage::from_pixel(4, 3, image::Rgb([20, 140, 220]));
    for (name, format, use_rgb) in [
        ("a.png", image::ImageFormat::Png, false),
        ("b.jpg", image::ImageFormat::Jpeg, true),
        ("c.gif", image::ImageFormat::Gif, false),
        ("d.webp", image::ImageFormat::WebP, false),
        ("e.bmp", image::ImageFormat::Bmp, true),
        ("f.ico", image::ImageFormat::Ico, false),
    ] {
        let p = dir.join(name);
        if use_rgb {
            rgb.save_with_format(&p, format).unwrap();
        } else {
            rgba.save_with_format(&p, format).unwrap();
        }
        match read_entry(&p).unwrap() {
            FileContent::Image(img) => assert_eq!(img.resolution(), [4, 3], "{name}"),
            FileContent::Text(_) => panic!("expected image for {name}"),
        }
    }

    let txt = dir.join("note.txt");
    std::fs::write(&txt, "hello").unwrap();
    assert!(matches!(read_entry(&txt), Ok(FileContent::Text(s)) if s == "hello"));

    let corrupt = dir.join("broken.png");
    std::fs::write(&corrupt, b"not a png").unwrap();
    assert!(read_entry(&corrupt).is_err());

    let huge = dir.join("huge.png");
    std::fs::File::create(&huge)
        .unwrap()
        .set_len(MAX_IMAGE_BYTES + 1)
        .unwrap();
    assert!(matches!(read_entry(&huge), Err(e) if e.contains("larger than")));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn image_window_uploads_texture_and_reloads_on_mtime_change() {
    let dir = std::env::temp_dir().join(format!("xade-imgvm-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("pic.png");
    std::fs::write(&path, b"placeholder").unwrap();

    let mut ed = Editors::default();
    let pixels = egui::ColorImage::filled([64, 32], egui::Color32::from_rgb(10, 20, 30));
    let id = ed.create_image(path.clone(), pixels);
    let vm = ed.map.get_mut(&id).unwrap();
    assert!(vm.is_image());
    assert!(vm.image.as_ref().unwrap().pending.is_some());

    frames(vm, 2);
    let img = vm.image.as_ref().unwrap();
    assert!(img.pending.is_none(), "uploaded and cleared");
    assert!(img.texture.is_some());

    vm.image.as_mut().unwrap().actual_size = true;
    frames(vm, 2);

    // Unchanged mtime needs no reload; a changed one is decoded by the check.
    let job = |vm: &EditorVm| DiskJob {
        id,
        path: path.clone(),
        known: vm.disk_mtime,
        image: true,
        dirty: false,
    };
    assert!(check_disk(job(vm)).is_none());
    vm.disk_mtime = Some(SystemTime::UNIX_EPOCH);
    let change = check_disk(job(vm)).unwrap().2;
    assert!(
        matches!(change, DiskChange::Image { pixels: Err(_) }),
        "placeholder bytes"
    );

    vm.image.as_mut().unwrap().reloading = true;
    vm.set_image(egui::ColorImage::filled([128, 64], egui::Color32::WHITE));
    let img = vm.image.as_ref().unwrap();
    assert_eq!(img.size, [128, 64]);
    assert!(img.actual_size, "zoom choice kept across reloads");
    assert!(!img.reloading);

    let _ = std::fs::remove_dir_all(&dir);
}

/// What the text of an empty, focused file holds after one Tab press with `modifiers`, and
/// whether that marked it changed.
fn after_tab(options: TextOptions, modifiers: egui::Modifiers) -> (String, bool) {
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let mut ed = Editors::default();
    let id = ed.create(None, String::new());
    let vm = ed.map.get_mut(&id).unwrap();
    let mut cache = CommonMarkCache::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0));
    let mut frame = |vm: &mut EditorVm, events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let mut job = None;
        ctx.run_ui(input, |ui| {
            job = show(ui, vm, &mut cache, options).highlight;
        })
        .drop_without_applying_deltas();
        if let Some(job) = job {
            vm.highlighted(job.run().unwrap());
        }
    };
    frame(vm, vec![]);
    frame(vm, vec![]);
    // Click into the text so it has focus.
    let click = egui::pos2(200.0, 120.0);
    for pressed in [true, false] {
        frame(
            vm,
            vec![
                egui::Event::PointerMoved(click),
                egui::Event::PointerButton {
                    pos: click,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }
    assert!(!vm.dirty);
    frame(
        vm,
        vec![egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }],
    );
    (vm.text.clone(), vm.dirty)
}

#[test]
fn tab_types_spaces_by_default_and_as_many_as_asked() {
    let options = TextOptions {
        insert_spaces: true,
        tab_size: 2,
        ..TextOptions::default()
    };
    assert_eq!(
        after_tab(options, egui::Modifiers::NONE),
        ("  ".to_string(), true)
    );
    let four = TextOptions {
        tab_size: 4,
        ..options
    };
    assert_eq!(
        after_tab(four, egui::Modifiers::NONE),
        ("    ".to_string(), true)
    );
}

#[test]
fn tab_types_a_tab_character_when_spaces_are_off() {
    let options = TextOptions {
        insert_spaces: false,
        ..TextOptions::default()
    };
    assert_eq!(
        after_tab(options, egui::Modifiers::NONE),
        ("\t".to_string(), true)
    );
}

#[test]
fn a_tab_chord_is_not_turned_into_spaces() {
    let (text, _) = after_tab(TextOptions::default(), egui::Modifiers::CTRL);
    assert!(!text.contains(' '), "{text:?}");
}

#[test]
fn a_cut_from_the_menu_is_undone_with_ctrl_z() {
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let mut ed = Editors::default();
    let id = ed.create(None, "hello".into());
    let vm = ed.map.get_mut(&id).unwrap();
    let mut cache = CommonMarkCache::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0));
    let mut frame = |vm: &mut EditorVm, events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let mut job = None;
        ctx.run_ui(input, |ui| {
            job = show(ui, vm, &mut cache, TextOptions::default()).highlight;
        })
        .drop_without_applying_deltas();
        if let Some(job) = job {
            vm.highlighted(job.run().unwrap());
        }
    };
    let key = |key, modifiers| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    frame(vm, vec![]);
    frame(vm, vec![]);
    let click = egui::pos2(200.0, 120.0);
    for pressed in [true, false] {
        frame(
            vm,
            vec![
                egui::Event::PointerMoved(click),
                egui::Event::PointerButton {
                    pos: click,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }
    // What was typed is newer than the text box's first undo point, which is "hello".
    frame(vm, vec![egui::Event::Text(" world".into())]);
    assert_eq!(vm.text, "hello world");
    frame(vm, vec![key(egui::Key::A, egui::Modifiers::COMMAND)]);
    frame(vm, vec![]);
    assert_eq!(
        vm.cut_selection(&ctx).as_deref(),
        Some("hello world"),
        "the selection is what is cut"
    );
    assert_eq!(vm.text, "");
    frame(vm, vec![]);
    frame(vm, vec![]);
    assert_eq!(vm.text, "", "nothing else changed it");
    frame(vm, vec![key(egui::Key::Z, egui::Modifiers::COMMAND)]);
    assert_eq!(vm.text, "hello world", "Ctrl+Z puts the cut text back");
}

#[test]
fn right_click_paste_inserts_text_and_ctrl_z_undoes_it() {
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let mut ed = Editors::default();
    let id = ed.create(Some(PathBuf::from("/tmp/xade-nope/a.md")), "hello".into());
    let vm = ed.map.get_mut(&id).unwrap();
    let mut cache = CommonMarkCache::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 400.0));
    let mut frame = |vm: &mut EditorVm, events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let mut job = None;
        ctx.run_ui(input, |ui| {
            job = show(ui, vm, &mut cache, TextOptions::default()).highlight;
        })
        .drop_without_applying_deltas();
        if let Some(job) = job {
            vm.highlighted(job.run().unwrap());
        }
    };
    let key = |key, modifiers| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    frame(vm, vec![]);
    frame(vm, vec![]);
    let click = egui::pos2(200.0, 120.0);
    for pressed in [true, false] {
        frame(
            vm,
            vec![
                egui::Event::PointerMoved(click),
                egui::Event::PointerButton {
                    pos: click,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }
    assert!(vm.paste_text(&ctx, " world\r\nnext"));
    assert_eq!(vm.text, "hello world\nnext");
    assert!(vm.dirty);
    frame(vm, vec![]);
    frame(vm, vec![key(egui::Key::Z, egui::Modifiers::COMMAND)]);
    assert_eq!(vm.text, "hello", "Ctrl+Z removes the pasted text");
    // Preview mode is read-only.
    vm.preview = true;
    assert!(!vm.paste_text(&ctx, "ignored"));
}

#[test]
fn formatting_markdown_uses_xade_fmt_on_unsaved_text_and_undoes_once() {
    let dir = std::env::temp_dir().join(format!("xade-ed-fmt-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("notes.md");
    let on_disk = "#  On disk\n";
    std::fs::write(&path, on_disk).unwrap();
    let unsaved = "#  Title\n\nIntro    text here\n";
    let expected = xade_tools::format_markdown(unsaved).unwrap();
    assert!(expected.contains("Intro text here"), "{expected:?}");
    let old_cursor = unsaved.find("here").unwrap();
    let new_cursor = expected.find("here").unwrap();

    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let mut ed = Editors::default();
    let id = ed.create(Some(path.clone()), unsaved.into());
    let vm = ed.map.get_mut(&id).unwrap();
    let mut cache = CommonMarkCache::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0));
    let mut frame = |vm: &mut EditorVm, events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let mut job = None;
        ctx.run_ui(input, |ui| {
            job = show(ui, vm, &mut cache, TextOptions::default()).highlight;
        })
        .drop_without_applying_deltas();
        if let Some(job) = job {
            vm.highlighted(job.run().unwrap());
        }
    };
    let key = |key, modifiers| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    frame(vm, vec![]);
    frame(vm, vec![]);
    let click = egui::pos2(200.0, 120.0);
    for pressed in [true, false] {
        frame(
            vm,
            vec![
                egui::Event::PointerMoved(click),
                egui::Event::PointerButton {
                    pos: click,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }
    vm.last_cursor = Some(egui::text::CCursorRange::one(egui::text::CCursor::new(
        old_cursor,
    )));
    assert!(matches!(vm.format_markdown(&ctx), Ok(true)));
    assert_eq!(vm.text, expected);
    assert!(vm.dirty, "formatting an edit leaves the buffer dirty");
    let caret: usize = vm.last_cursor.unwrap().primary.index.into();
    assert_eq!(
        caret, new_cursor,
        "the cursor stays with the same word on its line"
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        on_disk,
        "formatting never writes the file"
    );
    frame(vm, vec![]);
    frame(vm, vec![key(egui::Key::Z, egui::Modifiers::COMMAND)]);
    assert_eq!(vm.text, unsaved, "one undo restores the buffer");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn formatting_formatted_markdown_keeps_it_clean_and_leaves_the_cursor() {
    let formatted = xade_tools::format_markdown("#  Title\n\n-   item\n").unwrap();
    let ctx = egui::Context::default();
    let mut ed = Editors::default();
    let id = ed.create(
        Some(PathBuf::from("/tmp/xade-nope/notes.md")),
        formatted.clone(),
    );
    let vm = ed.map.get_mut(&id).unwrap();
    let cursor = egui::text::CCursorRange::one(egui::text::CCursor::new(2));
    vm.last_cursor = Some(cursor);
    assert!(matches!(vm.format_markdown(&ctx), Ok(false)));
    assert_eq!(vm.text, formatted);
    assert!(!vm.dirty, "already formatted text is not dirty");
    assert_eq!(vm.last_cursor, Some(cursor));
}

#[test]
fn formatting_applies_only_to_editable_markdown() {
    let ctx = egui::Context::default();
    let mut ed = Editors::default();
    let text = "#  Title\n";
    let plain = ed.create(Some(PathBuf::from("/tmp/xade-nope/notes.txt")), text.into());
    let vm = ed.map.get_mut(&plain).unwrap();
    assert!(matches!(vm.format_markdown(&ctx), Ok(false)));
    assert_eq!(vm.text, text);
    assert!(!vm.dirty);

    let markdown = ed.create(Some(PathBuf::from("/tmp/xade-nope/notes.md")), text.into());
    let vm = ed.map.get_mut(&markdown).unwrap();
    vm.preview = true;
    assert!(matches!(vm.format_markdown(&ctx), Ok(false)));
    assert_eq!(vm.text, text);
    assert!(!vm.dirty);
    vm.preview = false;
    vm.loading = true;
    assert!(matches!(vm.format_markdown(&ctx), Ok(false)));
    assert_eq!(vm.text, text);
    assert!(!vm.dirty);
}

/// Draws `vm` for `n` frames of 16 ms in a window `width` x 700 and returns the on-screen y
/// (the middle) of the row of the editor text that holds `marker`, from the last frame.
fn row_y_of(
    vm: &mut EditorVm,
    width: f32,
    options: TextOptions,
    n: usize,
    marker: &str,
) -> Option<f32> {
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let mut cache = CommonMarkCache::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 700.0));
    let mut found = None;
    for i in 0..n {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            time: Some(i as f64 * 0.016),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            show(ui, vm, &mut cache, options);
            found = ui.ctx().graphics(|g| {
                let mut found = None;
                for c in g
                    .get(ui.layer_id())
                    .into_iter()
                    .flat_map(|l| l.all_entries())
                {
                    let egui::Shape::Text(t) = &c.shape else {
                        continue;
                    };
                    if t.galley.text() != vm.text {
                        continue;
                    }
                    for placed in &t.galley.rows {
                        let row: String = placed.glyphs.iter().map(|g| g.chr).collect();
                        if row.contains(marker) {
                            found = Some(t.pos.y + placed.rect().center().y);
                        }
                    }
                }
                found
            });
        });
        out.textures_delta.clear();
    }
    found
}

/// A file of `lines` short lines, line `at` holding `TARGET`.
fn lines_with_target(lines: usize, at: usize) -> String {
    (1..=lines)
        .map(|n| {
            if n == at {
                "TARGET".to_string()
            } else {
                format!("line {n}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn line_start_counts_chars_and_clamps_to_the_text() {
    let text = "ab\n\u{e9}\u{e9}\nlast";
    assert_eq!(view::line_start(text, 1), (0, 1));
    assert_eq!(view::line_start(text, 2), (3, 2));
    assert_eq!(view::line_start(text, 3), (6, 3), "chars, not bytes");
    assert_eq!(view::line_start(text, 0), (0, 1), "0 is the first line");
    assert_eq!(
        view::line_start(text, 999_999),
        (6, 3),
        "past the end is the last"
    );
    assert_eq!(view::line_start("", 5), (0, 1), "an empty file");
    assert_eq!(
        view::line_start("a\n", 2),
        (2, 2),
        "after a trailing newline"
    );
}

#[test]
fn a_pending_line_is_scrolled_to_once_and_then_left_to_the_user() {
    let mut ed = Editors::default();
    let id = ed.create(
        Some(PathBuf::from("/tmp/xade-nope/a.txt")),
        lines_with_target(400, 250),
    );
    let vm = ed.map.get_mut(&id).unwrap();
    vm.pending_line = Some(250);
    let y = row_y_of(vm, 900.0, MARKED, 60, "TARGET").expect("the row is on screen");
    assert!(
        (150.0..550.0).contains(&y),
        "line 250 is in view, near the middle: y = {y}"
    );
    assert_eq!(vm.pending_line, None, "taken once");

    // Without a request the top of the file stays where it was.
    let mut other = Editors::default();
    let id = other.create(
        Some(PathBuf::from("/tmp/xade-nope/b.txt")),
        lines_with_target(400, 250),
    );
    let vm = other.map.get_mut(&id).unwrap();
    let y = row_y_of(vm, 900.0, MARKED, 60, "TARGET").unwrap();
    assert!(y > 700.0, "still below the window: y = {y}");
}

#[test]
fn wrapped_lines_above_do_not_throw_the_scroll_off() {
    let wrapped = TextOptions {
        word_wrap: true,
        ..MARKED
    };
    // 12 lines of ~7 rows each above the target (kept under the inline highlighting size):
    // `line * row_height` would be far off.
    let long = "word ".repeat(100);
    let mut lines: Vec<String> = (1..=12).map(|_| long.clone()).collect();
    lines.push("TARGET".into());
    lines.extend((0..40).map(|n| format!("after {n}")));
    let mut ed = Editors::default();
    let id = ed.create(
        Some(PathBuf::from("/tmp/xade-nope/w.txt")),
        lines.join("\n"),
    );
    let vm = ed.map.get_mut(&id).unwrap();
    vm.pending_line = Some(13);
    let y = row_y_of(vm, 600.0, wrapped, 80, "TARGET").expect("the row is on screen");
    assert!((150.0..550.0).contains(&y), "y = {y}");
}

#[test]
fn a_line_past_the_end_or_in_an_empty_file_is_clamped_without_a_panic() {
    let mut ed = Editors::default();
    let short = ed.create(
        Some(PathBuf::from("/tmp/xade-nope/s.txt")),
        lines_with_target(300, 300),
    );
    let vm = ed.map.get_mut(&short).unwrap();
    vm.pending_line = Some(999_999);
    let y = row_y_of(vm, 900.0, MARKED, 60, "TARGET").expect("the last line is shown");
    assert!((0.0..700.0).contains(&y), "y = {y}");
    assert_eq!(vm.pending_line, None);

    let empty = ed.create(Some(PathBuf::from("/tmp/xade-nope/e.txt")), String::new());
    let vm = ed.map.get_mut(&empty).unwrap();
    vm.pending_line = Some(999_999);
    frames(vm, 5);
    assert_eq!(vm.pending_line, None, "consumed even with nothing to show");
    vm.pending_line = Some(0);
    frames(vm, 5);
    assert_eq!(vm.pending_line, None);
}

#[test]
fn a_line_waits_while_the_file_loads_and_for_the_source_view() {
    let mut ed = Editors::default();
    let id = ed.create_loading(PathBuf::from("/tmp/xade-nope/l.txt"));
    let vm = ed.map.get_mut(&id).unwrap();
    vm.go_to_line(Some(250));
    frames(vm, 5);
    assert_eq!(
        vm.pending_line,
        Some(250),
        "nothing to scroll while loading"
    );
    vm.loading = false;
    vm.text = lines_with_target(400, 250);
    vm.revision += 1;
    let y = row_y_of(vm, 900.0, MARKED, 60, "TARGET").expect("shown after the load");
    assert!((150.0..550.0).contains(&y), "y = {y}");
    assert_eq!(vm.pending_line, None);

    // A Markdown file in preview goes to its source, where the line is.
    let md = ed.create(
        Some(PathBuf::from("/tmp/xade-nope/m.md")),
        lines_with_target(400, 250),
    );
    let vm = ed.map.get_mut(&md).unwrap();
    vm.preview = true;
    vm.go_to_line(Some(250));
    assert!(!vm.preview);
    let y = row_y_of(vm, 900.0, MARKED, 60, "TARGET").expect("the source is shown");
    assert!((150.0..550.0).contains(&y), "y = {y}");
}

/// Runs `n` frames of `vm` and returns the context and the faint bands of the current line that
/// the last frame painted.
fn current_line_bands(
    vm: &mut EditorVm,
    options: TextOptions,
    n: usize,
) -> (egui::Context, Vec<egui::Rect>) {
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let mut cache = CommonMarkCache::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 700.0));
    let mut bands = Vec::new();
    for i in 0..n {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            time: Some(i as f64 * 0.016),
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| {
            show(ui, vm, &mut cache, options);
        });
        bands = out
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Rect(r) if r.fill == theme::current_line() => Some(r.rect),
                _ => None,
            })
            .collect();
        out.drop_without_applying_deltas();
    }
    (ctx, bands)
}

#[test]
fn going_to_a_line_focuses_the_text_and_bands_that_line() {
    let mut ed = Editors::default();
    let id = ed.create(
        Some(PathBuf::from("/tmp/xade-nope/c.txt")),
        lines_with_target(40, 5),
    );
    let vm = ed.map.get_mut(&id).unwrap();
    let (_, none) = current_line_bands(vm, MARKED, 5);
    assert!(none.is_empty(), "no band while the text has no focus");

    vm.go_to_line(Some(5));
    let (ctx, bands) = current_line_bands(vm, MARKED, 8);
    let edit_id = editor_text_id(id);
    assert!(ctx.memory(|m| m.has_focus(edit_id)), "the text is focused");
    let state = egui::TextEdit::load_state(&ctx, edit_id).expect("a text state");
    let at = state.cursor.char_range().expect("a cursor").primary.index;
    assert_eq!(usize::from(at), view::line_start(&vm.text, 5).0);
    let band = bands.first().expect("the line has a band");
    assert_eq!(bands.len(), 1);
    let row_y = row_y_of(vm, 600.0, MARKED, 8, "TARGET").expect("the target row");
    assert!(
        band.top() < row_y && row_y < band.bottom(),
        "the band {band:?} holds the row at {row_y}"
    );
    assert!(band.height() < 40.0, "one row tall: {band:?}");
    assert!(band.width() > 300.0, "across the text: {band:?}");
}

#[test]
fn the_band_covers_every_row_of_a_wrapped_line() {
    let wrapped = TextOptions {
        word_wrap: true,
        ..MARKED
    };
    let text = format!("first\n{}\nlast", "word ".repeat(100));
    let mut ed = Editors::default();
    let id = ed.create(Some(PathBuf::from("/tmp/xade-nope/cw.txt")), text);
    let vm = ed.map.get_mut(&id).unwrap();
    vm.go_to_line(Some(2));
    let (_, bands) = current_line_bands(vm, wrapped, 8);
    let band = bands.first().expect("a band");
    assert!(band.height() > 60.0, "several rows tall: {band:?}");
}

/// Right-clicks (without a selection) at `x`, the marker's row in the editor and returns the web
/// link the menu is asked about.
fn link_under_right_click(text: &str, marker: &str, nth_char: usize) -> Option<String> {
    let mut ed = Editors::default();
    let id = ed.create(Some(PathBuf::from("/tmp/xade-nope/u.txt")), text.into());
    let vm = ed.map.get_mut(&id).unwrap();
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let mut cache = CommonMarkCache::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0));
    let mut spot = None;
    let mut asked = None;
    for i in 0..6 {
        let mut events = Vec::new();
        if let (5, Some(pos)) = (i, spot) {
            for pressed in [true, false] {
                events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Secondary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
            }
        }
        let input = egui::RawInput {
            screen_rect: Some(screen),
            time: Some(i as f64 * 0.016),
            events,
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| {
            show(ui, vm, &mut cache, MARKED);
            if spot.is_none() {
                spot = ui.ctx().graphics(|g| {
                    g.get(ui.layer_id())?.all_entries().find_map(|c| {
                        let egui::Shape::Text(t) = &c.shape else {
                            return None;
                        };
                        if t.galley.text() != vm.text {
                            return None;
                        }
                        let at = vm.text.find(marker)? + nth_char;
                        let r = t.galley.pos_from_cursor(egui::text::CCursor::new(at));
                        Some(t.pos + r.center().to_vec2() + egui::vec2(2.0, 0.0))
                    })
                });
            }
        });
        if i == 5 {
            asked = crate::ui::selection_menu::asked_link(&ctx);
        }
        out.drop_without_applying_deltas();
    }
    asked
}

#[test]
fn right_clicking_an_address_in_a_file_offers_to_open_it() {
    let text = "see https://example.com/docs. and (https://b.org/x), then plain words";
    for nth in [0, 5, 20] {
        assert_eq!(
            link_under_right_click(text, "https://example", nth).as_deref(),
            Some("https://example.com/docs"),
            "{nth}"
        );
    }
    assert_eq!(
        link_under_right_click(text, "https://b.org", 4).as_deref(),
        Some("https://b.org/x")
    );
    assert_eq!(link_under_right_click(text, "plain", 1), None);
    assert_eq!(link_under_right_click(text, "see", 1), None);
}
