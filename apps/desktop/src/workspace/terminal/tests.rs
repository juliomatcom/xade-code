#![allow(clippy::unwrap_used, clippy::expect_used)]

use egui::{Event, ImeEvent, Key, Modifiers};

use super::input::{encode, Input, Mode};
use super::*;
use crate::settings::theme;

const OFF_MAC: Mode = Mode {
    mac: false,
    ctrl: false,
    app_cursor: false,
    bracketed_paste: false,
    has_selection: false,
};
const MAC: Mode = Mode {
    mac: true,
    ..OFF_MAC
};

fn press(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn sent(event: Event, mode: Mode) -> String {
    match encode(&event, mode) {
        Input::Bytes(b) => String::from_utf8(b).unwrap(),
        other => panic!("{event:?} gave {other:?}"),
    }
}

#[test]
fn text_and_ime_commits_are_sent_as_utf8() {
    assert_eq!(sent(Event::Text("ñ".into()), MAC), "ñ");
    assert_eq!(
        sent(Event::Ime(ImeEvent::Commit("中".into())), OFF_MAC),
        "中"
    );
}

#[test]
fn ctrl_space_sends_only_the_nul() {
    for mode in [MAC, OFF_MAC] {
        let held = Mode { ctrl: true, ..mode };
        assert_eq!(
            encode(&press(Key::Space, Modifiers::CTRL), held),
            Input::Bytes(vec![0])
        );
        assert_eq!(encode(&Event::Text(" ".into()), held), Input::None);
    }
}

#[test]
fn editing_keys() {
    let none = Modifiers::NONE;
    for (key, mods, bytes) in [
        (Key::Enter, none, "\r"),
        (Key::Backspace, none, "\x7f"),
        (Key::Backspace, Modifiers::CTRL, "\x08"),
        (Key::Tab, none, "\t"),
        (Key::Tab, Modifiers::SHIFT, "\x1b[Z"),
        (Key::Escape, none, "\x1b"),
        (Key::Insert, none, "\x1b[2~"),
        (Key::Delete, none, "\x1b[3~"),
        (Key::PageUp, none, "\x1b[5~"),
        (Key::PageDown, none, "\x1b[6~"),
        (Key::PageUp, Modifiers::SHIFT, "\x1b[5;2~"),
        (Key::F1, none, "\x1bOP"),
        (Key::F2, none, "\x1bOQ"),
        (Key::F3, none, "\x1bOR"),
        (Key::F4, none, "\x1bOS"),
        (Key::F5, none, "\x1b[15~"),
        (Key::F6, none, "\x1b[17~"),
        (Key::F7, none, "\x1b[18~"),
        (Key::F8, none, "\x1b[19~"),
        (Key::F9, none, "\x1b[20~"),
        (Key::F10, none, "\x1b[21~"),
        (Key::F11, none, "\x1b[23~"),
        (Key::F12, none, "\x1b[24~"),
    ] {
        for mode in [MAC, OFF_MAC] {
            assert_eq!(sent(press(key, mods), mode), bytes, "{key:?} {mods:?}");
        }
    }
}

#[test]
fn cursor_keys_follow_application_mode_and_modifiers() {
    let app = Mode {
        app_cursor: true,
        ..MAC
    };
    for (key, last) in [
        (Key::ArrowUp, 'A'),
        (Key::ArrowDown, 'B'),
        (Key::ArrowRight, 'C'),
        (Key::ArrowLeft, 'D'),
        (Key::Home, 'H'),
        (Key::End, 'F'),
    ] {
        assert_eq!(
            sent(press(key, Modifiers::NONE), MAC),
            format!("\x1b[{last}")
        );
        assert_eq!(
            sent(press(key, Modifiers::NONE), app),
            format!("\x1bO{last}")
        );
        assert_eq!(
            sent(press(key, Modifiers::SHIFT), app),
            format!("\x1b[1;2{last}")
        );
        assert_eq!(
            sent(press(key, Modifiers::ALT), MAC),
            format!("\x1b[1;3{last}")
        );
        assert_eq!(
            sent(press(key, Modifiers::CTRL), MAC),
            format!("\x1b[1;5{last}")
        );
    }
}

#[test]
fn ctrl_types_control_characters() {
    for (key, byte) in [
        (Key::A, 0x01),
        (Key::C, 0x03),
        (Key::D, 0x04),
        (Key::Z, 0x1a),
        (Key::Space, 0x00),
        (Key::OpenBracket, 0x1b),
        (Key::Backslash, 0x1c),
        (Key::CloseBracket, 0x1d),
    ] {
        assert_eq!(
            encode(&press(key, Modifiers::CTRL), MAC),
            Input::Bytes(vec![byte]),
            "{key:?}"
        );
    }
}

#[test]
fn cmd_altgr_releases_and_plain_letters_send_nothing() {
    let cmd = Modifiers::MAC_CMD | Modifiers::COMMAND;
    assert_eq!(encode(&press(Key::C, cmd), MAC), Input::None);
    assert_eq!(encode(&press(Key::ArrowUp, cmd), MAC), Input::None);
    let altgr = Modifiers::CTRL | Modifiers::ALT;
    assert_eq!(encode(&press(Key::Q, altgr), OFF_MAC), Input::None);
    // Letters arrive as `Text`.
    assert_eq!(encode(&press(Key::A, Modifiers::NONE), MAC), Input::None);
    let release = Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: false,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    assert_eq!(encode(&release, MAC), Input::None);
}

#[test]
fn copy_and_cut_stand_for_ctrl_c_and_ctrl_x_off_mac() {
    let selected = |mode| Mode {
        has_selection: true,
        ..mode
    };
    assert_eq!(encode(&Event::Copy, selected(MAC)), Input::Copy);
    assert_eq!(encode(&Event::Copy, selected(OFF_MAC)), Input::Copy);
    assert_eq!(encode(&Event::Copy, MAC), Input::None);
    assert_eq!(sent(Event::Copy, OFF_MAC), "\x03");
    assert_eq!(sent(Event::Cut, OFF_MAC), "\x18");
    assert_eq!(encode(&Event::Cut, MAC), Input::None);
}

#[test]
fn paste_sends_enter_for_line_breaks_and_brackets_when_asked() {
    let paste = |s: &str| Event::Paste(s.into());
    assert_eq!(sent(paste("a\r\nb\nc"), MAC), "a\rb\rc");
    let bracketed = Mode {
        bracketed_paste: true,
        ..MAC
    };
    assert_eq!(sent(paste("ls\n"), bracketed), "\x1b[200~ls\r\x1b[201~");
    // A paste cannot close the bracket early, not even by splicing a new marker together.
    assert_eq!(
        sent(paste("a\x1b[201~b\x1b[2\x1b[201~01~c"), bracketed),
        "\x1b[200~abc\x1b[201~"
    );
}

#[test]
fn login_arg_is_for_posix_shells() {
    for shell in ["/bin/sh", "/bin/zsh", "/opt/homebrew/bin/fish", "bash"] {
        assert_eq!(pty::login_arg(Path::new(shell)), Some("-l"), "{shell}");
    }
    for shell in ["/bin/tcsh", "/usr/local/bin/nu", "pwsh", "/"] {
        assert_eq!(pty::login_arg(Path::new(shell)), None, "{shell}");
    }
}

#[test]
fn a_configured_shell_names_the_window() {
    let vm = TerminalVm::new(Some(Path::new("/bin/sh")), PathBuf::from("/tmp/project"));
    assert_eq!(vm.title, "sh — project");
    // The default shell is named once it has started.
    let vm = TerminalVm::new(None, PathBuf::from("/tmp/project"));
    assert_eq!(vm.title, "Terminal — project");
}

#[test]
fn the_wheel_scrolls_history_and_drives_full_screen_programs_with_arrows() {
    let mut vm = TerminalVm::new(None, PathBuf::from("/"));
    vm.resize(3, 20);
    for line in 1..=40 {
        vm.shared
            .parser()
            .process(format!("line {line}\r\n").as_bytes());
    }
    let scrollback = |vm: &TerminalVm| vm.shared.parser().screen().scrollback();
    let top = |vm: &TerminalVm| vm.shared.parser().screen().contents();
    // Further back than the screen is tall.
    vm.scroll(10);
    assert_eq!(scrollback(&vm), 10);
    assert!(top(&vm).starts_with("line 29"), "{}", top(&vm));
    vm.scroll(-4);
    assert_eq!(scrollback(&vm), 6);
    vm.scroll(-100);
    assert_eq!(scrollback(&vm), 0);
    vm.scroll(1000);
    assert!(top(&vm).starts_with("line 1\n"), "{}", top(&vm));
    vm.clear();
    assert_eq!(scrollback(&vm), 0);
    assert_eq!(top(&vm).trim(), "");
    vm.shared.parser().process(b"\x1b[?1049h");
    vm.scroll(3);
    assert_eq!(scrollback(&vm), 0);
}

#[test]
fn colors_follow_the_theme_the_palette_and_the_cube() {
    use egui::Color32;
    use vt100::Color;
    let color = |c| theme::terminal_color(c, true);
    assert_eq!(color(Color::Default), theme::text());
    assert_eq!(
        theme::terminal_color(Color::Default, false),
        theme::bg_file()
    );
    assert_eq!(theme::terminal_bg(), theme::bg_file());
    assert_eq!(theme::terminal_cursor(), theme::accent());
    let ansi = match theme::mode() {
        theme::Mode::Dark
        | theme::Mode::Abyss
        | theme::Mode::Blood
        | theme::Mode::Circuit
        | theme::Mode::Custom => &theme::ANSI_DARK,
        theme::Mode::Light | theme::Mode::Sunset => &theme::ANSI_LIGHT,
    };
    assert_eq!(color(Color::Idx(0)), ansi[0]);
    assert_eq!(color(Color::Idx(15)), ansi[15]);
    assert_eq!(color(Color::Idx(16)), Color32::from_rgb(0, 0, 0));
    assert_eq!(color(Color::Idx(67)), Color32::from_rgb(95, 135, 175));
    assert_eq!(color(Color::Idx(231)), Color32::from_rgb(255, 255, 255));
    assert_eq!(color(Color::Idx(232)), Color32::from_rgb(8, 8, 8));
    assert_eq!(color(Color::Idx(255)), Color32::from_rgb(238, 238, 238));
    assert_eq!(color(Color::Rgb(1, 2, 3)), Color32::from_rgb(1, 2, 3));
}

#[test]
fn selection_reads_in_order_from_either_end() {
    let shared = Shared::new(4, 20);
    shared.parser().process(b"hello world\r\nsecond line");
    let parser = shared.parser();
    let cell = |row, col| Cell { row, col };
    let text = |a, b| selection_text(parser.screen(), a, b);
    assert_eq!(text(cell(0, 0), cell(0, 4)), "hello");
    assert_eq!(text(cell(0, 4), cell(0, 0)), "hello");
    assert_eq!(text(cell(1, 5), cell(0, 6)), "world\nsecond");
}

#[test]
fn cursor_and_device_queries_are_answered() {
    let shared = Shared::new(10, 20);
    let reply = |input: &[u8]| {
        let mut parser = shared.parser();
        parser.process(input);
        String::from_utf8(std::mem::take(&mut parser.callbacks_mut().pending)).unwrap()
    };
    assert_eq!(reply(b"\x1b[3;5H\x1b[6n"), "\x1b[3;5R");
    assert_eq!(reply(b"\x1b[c"), "\x1b[?1;2c");
    assert_eq!(reply(b"\x1b[0c"), "\x1b[?1;2c");
    assert_eq!(reply(b"\x1b[>c\x1b[5n\x1b[?6n"), "");
}

#[test]
fn an_exit_closes_the_window_but_a_kill_or_failure_keeps_it() {
    let mut terminals = Terminals::default();
    let mut add = |exit| {
        let vm = TerminalVm::new(None, PathBuf::from("/"));
        if let Some(exit) = exit {
            vm.shared.set_exit(exit);
        }
        terminals.insert(vm)
    };
    let clean = add(Some(Exit::Code(0)));
    let failed_command = add(Some(Exit::Code(3)));
    add(Some(Exit::Killed("Killed".into())));
    add(Some(Exit::Failed("no such shell".into())));
    add(None);
    let mut close = terminals.poll_exits();
    close.sort_by_key(|id| id.0);
    assert_eq!(close, [clean, failed_command]);

    let vm = terminals.remove(clean).unwrap();
    assert!(!terminals.contains(clean));
    terminals.put(clean, vm);
    assert!(terminals.get(clean).is_some() && terminals.get_mut(clean).is_some());
    assert!(terminals.screens().iter().all(|(_, text)| text.is_empty()));
    terminals.attach(clean, Err("late".into()));
    terminals.close_all();
    assert!(!terminals.contains(clean));
}

#[test]
fn a_shell_that_cannot_start_is_reported_as_failed() {
    let mut vm = TerminalVm::new(None, PathBuf::from("/"));
    let result = pty::spawn(
        Some(Path::new("/nonexistent/shell")),
        Path::new("/"),
        vm.shared.clone(),
        egui::Context::default(),
    );
    vm.attach(result);
    assert!(matches!(vm.shared.exit(), Some(Exit::Failed(_))));
}

/// A three-row terminal that has printed `lines` lines, each "line N".
fn history(lines: usize) -> TerminalVm {
    let mut vm = TerminalVm::new(None, PathBuf::from("/"));
    vm.resize(3, 20);
    for n in 1..=lines {
        vm.shared.feed(format!("\r\nline {n}").as_bytes());
    }
    vm
}

#[test]
fn search_reads_history_and_screen_in_order_and_leaves_the_view_alone() {
    let mut vm = history(10);
    vm.shared
        .feed("\r\nNEEDLE and needle\r\n中 needle".as_bytes());
    // The first line is empty: "line 1" is row 1.
    assert_eq!(vm.find_rows("line 1"), [1, 10]);
    assert_eq!(vm.find_rows("Needle"), [11, 11, 12]);
    assert_eq!(vm.find_rows("line"), (1..=10).collect::<Vec<_>>());
    assert!(vm.find_rows("").is_empty() && vm.find_rows("absent").is_empty());
    vm.scroll_to(4);
    vm.find_rows("line");
    assert_eq!(vm.shared.parser().screen().scrollback(), 4);
}

#[test]
fn the_current_match_is_brought_to_the_middle_of_the_view() {
    let mut vm = history(20);
    let rows = vm.find_rows("line 1");
    assert_eq!(rows.first(), Some(&1));
    let shown = |vm: &TerminalVm| vm.shared.parser().screen().contents();
    vm.reveal_row(rows[1]);
    assert_eq!(shown(&vm), "line 9\nline 10\nline 11");
    // Near either end the view stops at it.
    vm.reveal_row(0);
    assert!(shown(&vm).ends_with("line 1\nline 2"), "{}", shown(&vm));
    vm.reveal_row(20);
    assert_eq!(vm.shared.parser().screen().scrollback(), 0);
}

#[test]
fn new_output_a_resize_and_clear_count_as_changes() {
    let mut vm = history(1);
    let mut last = vm.shared.revision();
    let mut changed = |vm: &TerminalVm| {
        let now = vm.shared.revision();
        std::mem::replace(&mut last, now) != now
    };
    vm.scroll_to(1);
    assert!(!changed(&vm));
    vm.shared.feed(b"more");
    assert!(changed(&vm));
    vm.resize(5, 20);
    assert!(changed(&vm));
    vm.clear();
    assert!(changed(&vm));
}

#[cfg(unix)]
mod live {
    use std::time::{Duration, Instant};

    use super::*;

    fn wait_for(what: &str, timeout: Duration, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + timeout;
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn shell() -> TerminalVm {
        let cwd = std::env::temp_dir();
        let mut vm = TerminalVm::new(Some(Path::new("/bin/sh")), cwd.clone());
        let result = pty::spawn(
            Some(Path::new("/bin/sh")),
            &cwd,
            vm.shared.clone(),
            egui::Context::default(),
        );
        vm.attach(result);
        assert!(vm.pty.is_some(), "{:?}", vm.shared.exit());
        vm
    }

    fn run(vm: &mut TerminalVm, line: &str, expect: &str) {
        vm.send(format!("{line}\r").into_bytes());
        let shared = vm.shared.clone();
        wait_for(expect, Duration::from_secs(5), || {
            shared.parser().screen().contents().contains(expect)
        });
    }

    fn assert_reaped(pid: u32) {
        wait_for("the shell to be reaped", Duration::from_secs(2), || {
            !xade_core::proc::pid_alive(pid)
        });
    }

    #[test]
    fn runs_commands_resizes_and_is_reaped_on_close() {
        let mut vm = shell();
        let pid = vm.pid.unwrap();
        run(&mut vm, "echo xade-$((1+1))", "xade-2");
        run(&mut vm, "echo $TERM_PROGRAM-$TERM", "xade-xterm-256color");
        vm.resize(30, 100);
        run(&mut vm, "echo size-$(stty size | tr ' ' x)", "size-30x100");
        drop(vm);
        assert_reaped(pid);
    }

    #[test]
    fn a_shell_that_ignores_the_hangup_is_killed() {
        let mut vm = shell();
        let pid = vm.pid.unwrap();
        run(&mut vm, "trap '' HUP; echo trap-$((1+1))", "trap-2");
        drop(vm);
        assert_reaped(pid);
    }

    #[test]
    fn closing_does_not_run_a_half_typed_command() {
        let marker = std::env::temp_dir().join(format!("xade-term-{}", uuid::Uuid::new_v4()));
        let mut vm = shell();
        let pid = vm.pid.unwrap();
        run(&mut vm, "trap '' HUP; echo ready-$((1+1))", "ready-2");
        vm.send(format!("touch {}", marker.display()).into_bytes());
        let shared = vm.shared.clone();
        wait_for("the typed text", Duration::from_secs(5), || {
            shared.parser().screen().contents().contains("touch ")
        });
        drop(vm);
        assert_reaped(pid);
        std::thread::sleep(Duration::from_millis(100));
        assert!(!marker.exists(), "the half-typed command ran");
    }

    #[test]
    fn a_clean_exit_is_reported() {
        let mut vm = shell();
        vm.send(b"exit 3\r".to_vec());
        let shared = vm.shared.clone();
        wait_for("the exit", Duration::from_secs(5), || {
            shared.exit().is_some()
        });
        assert_eq!(shared.exit(), Some(Exit::Code(3)));
        assert_reaped(vm.pid.unwrap());
    }
}
