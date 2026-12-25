//! Drives the controller against `fake_cua_driver.py`, which replays `fixtures/` for the pinned
//! version. Nothing touches this machine's desktop.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use xade_computer::{ComputerController, ControlMode, Driver, Host, Platform, Settings};
use xade_core::SessionId;

/// The pid the fixtures give Xade Code's window.
const XADE_PID: u32 = 4242;

const BACKGROUND: Settings = Settings {
    mode: ControlMode::Background,
    allow_screenshots: true,
};
const FOREGROUND: Settings = Settings {
    mode: ControlMode::Foreground,
    allow_screenshots: true,
};

struct Fake {
    dir: tempfile::TempDir,
    computer: ComputerController,
    idle: Arc<Mutex<f64>>,
    session: SessionId,
}

impl Fake {
    fn new(platform: Platform, settings: Settings) -> Self {
        let own = Box::new(|| vec![std::process::id(), XADE_PID]);
        Self::with_own_pids(platform, settings, own)
    }

    fn with_own_pids(
        platform: Platform,
        settings: Settings,
        own_pids: Box<dyn Fn() -> Vec<u32> + Send + Sync>,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_cua_driver.py");
        let driver = Driver {
            program: if cfg!(windows) { "python" } else { "python3" }.into(),
            prefix: vec![
                script.into(),
                "--fake-dir".into(),
                dir.path().to_string_lossy().into_owned(),
            ],
            app: None,
        };
        let idle = Arc::new(Mutex::new(60.0));
        let since = idle.clone();
        let host = Host {
            platform,
            own_pids,
            idle_seconds: Box::new(move || Some(*since.lock().unwrap())),
        };
        let computer = ComputerController::with(dir.path(), Some(driver), host);
        let session = SessionId::new();
        computer.enable(session, settings).expect("enable");
        Fake {
            dir,
            computer,
            idle,
            session,
        }
    }

    fn scenario(&self, scenario: Value) {
        std::fs::write(self.dir.path().join("scenario.json"), scenario.to_string()).unwrap();
    }

    /// The result's text and whether it is an error.
    fn call(&self, arguments: Value) -> (String, bool) {
        let result = self.computer.call(self.session, &arguments);
        read(&result)
    }

    fn ok(&self, arguments: Value) -> String {
        let (text, error) = self.call(arguments.clone());
        assert!(!error, "{arguments}: {text}");
        text
    }

    fn err(&self, arguments: Value) -> String {
        let (text, error) = self.call(arguments.clone());
        assert!(error, "{arguments}: {text}");
        text
    }

    /// Driver calls so far, window lists left out.
    fn sent(&self) -> Vec<(String, Value)> {
        lines(&self.dir.path().join("calls.jsonl"))
            .into_iter()
            .map(|c| (c["name"].as_str().unwrap().into(), c["arguments"].clone()))
            .filter(|(name, _): &(String, Value)| name != "list_windows")
            .collect()
    }

    fn last(&self) -> (String, Value) {
        self.sent().pop().expect("a driver call")
    }

    /// Every argument sent must exist in the pinned driver's recorded schema.
    fn assert_matches_schema(&self) {
        let schemas: Value = serde_json::from_str(include_str!("../fixtures/tools.json")).unwrap();
        for call in lines(&self.dir.path().join("calls.jsonl")) {
            let name = call["name"].as_str().unwrap();
            let schema = &schemas[name];
            assert!(schema.is_object(), "unknown tool {name}");
            for (key, value) in call["arguments"].as_object().unwrap() {
                let property = &schema["properties"][key];
                assert!(property.is_object(), "{name} has no argument {key}");
                if let Some(allowed) = property["enum"].as_array() {
                    assert!(allowed.contains(value), "{name}.{key} = {value}");
                }
            }
            for required in schema["required"].as_array().into_iter().flatten() {
                let required = required.as_str().unwrap();
                assert!(
                    call["arguments"].get(required).is_some(),
                    "{name} needs {required}"
                );
            }
        }
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.computer.shutdown();
    }
}

fn read(result: &Value) -> (String, bool) {
    (
        result["content"][0]["text"].as_str().unwrap().to_string(),
        result["isError"].as_bool().unwrap_or(false),
    )
}

fn lines(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn observe(screenshot: bool) -> Value {
    json!({"action": "observe", "screenshot": screenshot})
}

#[test]
fn observe_lists_other_windows_and_marks_and_hides_passwords() {
    let fake = Fake::new(Platform::MacOs, BACKGROUND);
    let text = fake.ok(observe(false));
    assert!(
        text.starts_with(
            "Target: TextEdit — Untitled\n\
             Other windows: Notes — Shopping\n\
             [0] window \"Untitled\"\n\
             [1] textarea \"First Text View\"\n\
             [2] button (close)\n\
             [3] button (full screen)\n\
             [4] button (minimize)\n"
        ),
        "{text}"
    );
    assert!(!text.contains("_NS:"), "{text}");
    assert!(text.contains("\n[5] menubutton \"document actions\" (disabled)\n"));
    assert!(text.ends_with("\n[14] menubaritem \"Help\""), "{text}");
    let (name, arguments) = fake.last();
    assert_eq!(name, "get_window_state");
    assert_eq!(arguments["max_elements"], 150);
    assert_eq!(arguments["include_screenshot"], false);
    fake.assert_matches_schema();
}

/// Read back after the recorded `type_text`: the field's value is its label, shown once.
#[test]
fn a_typed_value_is_read_back_once() {
    let fake = Fake::new(Platform::MacOs, BACKGROUND);
    fake.scenario(json!({"replies": {"get_window_state": ["window_state_typed"]}}));
    let seen = fake.ok(observe(false));
    assert!(seen.contains("\n[1] textarea \"fixture\"\n"), "{seen}");
}

#[test]
fn a_screenshot_is_attached_only_when_allowed() {
    let fake = Fake::new(Platform::MacOs, BACKGROUND);
    let result = fake.computer.call(fake.session, &observe(true));
    assert!(read(&result).0.ends_with("[screenshot 1280x835]"));
    assert_eq!(result["content"][1]["type"], "image");
    assert_eq!(fake.last().1["max_image_dimension"], 1280);

    fake.computer.update(
        fake.session,
        Settings {
            allow_screenshots: false,
            ..BACKGROUND
        },
    );
    let result = fake.computer.call(fake.session, &observe(true));
    assert!(read(&result).0.contains("screenshots are off"));
    assert_eq!(result["content"].as_array().unwrap().len(), 1);
    assert_eq!(fake.last().1["include_screenshot"], false);
    assert!(fake
        .err(json!({"action": "click", "x": 1, "y": 1}))
        .contains("screenshots are off"));
}

#[test]
fn clicks_go_to_a_mark_or_a_screenshot_pixel_and_stale_the_marks() {
    let fake = Fake::new(Platform::MacOs, BACKGROUND);
    assert!(fake
        .err(json!({"action": "click", "mark": 0}))
        .contains("observe"));
    fake.ok(observe(false));
    let ack = fake.ok(json!({"action": "click", "mark": 0}));
    assert_eq!(ack, "ok; focus=TextEdit — Untitled; marks stale");
    assert_eq!(
        fake.last().1,
        json!({"pid": 501, "element_token": "s00000001:0", "delivery_mode": "background"})
    );
    assert!(fake
        .err(json!({"action": "click", "mark": 0}))
        .contains("stale mark"));
    assert!(fake
        .err(json!({"action": "click", "x": 10, "y": 10}))
        .contains("no screenshot"));

    fake.ok(observe(true));
    fake.ok(json!({"action": "click", "x": 10, "y": 20, "button": "right"}));
    assert_eq!(
        fake.last().1,
        json!({"pid": 501, "window_id": 11, "x": 10.0, "y": 20.0, "button": "right",
               "delivery_mode": "background"})
    );
    assert!(fake
        .err(json!({"action": "click", "x": 1280, "y": 1}))
        .contains("outside"));
    fake.ok(json!({"action": "click", "x": 1, "y": 1, "double": true}));
    assert_eq!(fake.last().0, "double_click");
    fake.assert_matches_schema();
}

#[test]
fn the_other_actions_reach_the_driver_in_its_own_terms() {
    let fake = Fake::new(Platform::MacOs, BACKGROUND);
    fake.ok(observe(false));
    // A drag between marks measures the window without showing the image.
    fake.ok(json!({"action": "drag", "from_mark": 1, "to_mark": 2}));
    let (name, drag) = fake.last();
    assert_eq!(name, "drag");
    // The text area is centred on (753, 324) and the close button on (441, 116); the window
    // starts at (425, 100) and its screenshot is 1280 pixels for 673 points.
    assert_eq!(
        (drag["from_x"].as_f64(), drag["from_y"].as_f64()),
        (Some(624.0), Some(426.0))
    );
    assert_eq!(
        (drag["to_x"].as_f64(), drag["to_y"].as_f64()),
        (Some(30.0), Some(30.0))
    );

    fake.ok(json!({"action": "scroll", "dy": 3, "dx": -2}));
    let sent = fake.sent();
    let scrolls: Vec<_> = sent.iter().filter(|(n, _)| n == "scroll").collect();
    assert_eq!(scrolls[0].1["direction"], "down");
    assert_eq!(scrolls[0].1["amount"], 3);
    assert_eq!(scrolls[1].1["direction"], "left");

    fake.ok(json!({"action": "key", "combo": "enter"}));
    assert_eq!(fake.last().0, "press_key");
    assert_eq!(fake.last().1["key"], "return");
    fake.ok(json!({"action": "key", "combo": "cmd+l"}));
    assert_eq!(fake.last().0, "hotkey");
    assert_eq!(fake.last().1["keys"], json!(["cmd", "l"]));

    assert_eq!(
        fake.ok(json!({"action": "focus_window", "app": "notes"})),
        "ok; target=Notes — Shopping"
    );
    assert_eq!(
        fake.ok(json!({"action": "wait", "ms": 10})),
        "ok; waited 10 ms"
    );
    fake.assert_matches_schema();
}

#[test]
fn typed_text_is_never_echoed() {
    let fake = Fake::new(Platform::MacOs, BACKGROUND);
    // The recorded password box.
    fake.scenario(json!({"replies": {"get_window_state": ["password_dialog"]}}));
    let seen = fake.ok(observe(false));
    assert!(seen.contains("\n[2] password field \"\"\n"), "{seen}");
    assert!(!seen.contains('\u{f79a}'), "not even its mask: {seen}");
    assert_eq!(
        fake.ok(json!({"action": "type", "text": "hunter2", "mark": 2})),
        "ok; typed [hidden]; focus=TextEdit — Untitled; marks stale"
    );
    assert_eq!(
        fake.ok(json!({"action": "type", "text": "hello"})),
        "ok; typed 5 chars; focus=TextEdit — Untitled; marks stale"
    );
    fake.scenario(json!({"replies": {"type_text": ["unknown_tool"]}}));
    for bad in [
        json!({"action": "type", "text": "hunter2", "mark": 99}),
        json!({"action": "type", "text": "hunter2", "mark": "hunter2"}),
    ] {
        assert!(!fake.err(bad).contains("hunter2"));
    }
    fake.assert_matches_schema();
}

#[test]
fn xades_own_windows_are_never_a_target() {
    let fake = Fake::new(Platform::MacOs, BACKGROUND);
    assert!(fake
        .err(json!({"action": "focus_window", "app": "xade"}))
        .contains("Xade Code's own windows"));
    assert!(fake
        .err(json!({"action": "focus_window", "title": "Workspace"}))
        .contains("Xade Code's own windows"));
    assert!(fake
        .err(json!({"action": "observe", "app": "xade"}))
        .contains("no window"));
    // Front window and all, Xade Code is not picked or listed.
    assert!(fake.ok(observe(false)).starts_with("Target: TextEdit"));
    assert!(fake.sent().iter().all(|(_, a)| a["pid"] != XADE_PID));
}

/// With the real machine's notion of Xade Code's processes: only Xade Code itself, not what it started.
#[test]
fn an_app_started_by_xade_can_be_driven() {
    let mut child = std::process::Command::new(if cfg!(windows) { "python" } else { "python3" })
        .args(["-c", "import time; time.sleep(30)"])
        .spawn()
        .unwrap();
    let fake = Fake::with_own_pids(Platform::MacOs, BACKGROUND, Host::default().own_pids);
    let window = |pid: u32, id: u64, app: &str| {
        json!({"window_id": id, "pid": pid, "app_name": app, "title": app,
               "bounds": {"x": 0, "y": 0, "width": 10, "height": 10},
               "layer": 0, "z_index": 0, "is_on_screen": true})
    };
    fake.scenario(json!({"extra_windows": [
        window(child.id(), 20, "UnderTest"),
        window(std::process::id(), 21, "Mine"),
    ]}));
    let started = fake.call(json!({"action": "focus_window", "app": "undertest"}));
    let own = fake.call(json!({"action": "focus_window", "app": "mine"}));
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(started, ("ok; target=UnderTest — UnderTest".into(), false));
    assert!(
        own.1 && own.0.contains("Xade Code's own windows"),
        "{own:?}"
    );
}

#[test]
fn one_session_drives_at_a_time_until_its_turn_ends() {
    let fake = Fake::new(Platform::MacOs, BACKGROUND);
    let other = SessionId::new();
    fake.computer.enable(other, BACKGROUND).unwrap();
    fake.ok(observe(false));
    assert_eq!(fake.computer.holder(), Some(fake.session));
    let (text, error) = read(&fake.computer.call(other, &observe(false)));
    assert!(error && text.starts_with("busy"), "{text}");
    fake.computer.turn_ended(fake.session);
    assert_eq!(fake.computer.holder(), None);
    assert!(!read(&fake.computer.call(other, &observe(false))).1);

    fake.computer.disable(other);
    let (text, error) = read(&fake.computer.call(other, &observe(false)));
    assert!(error && text.contains("turned off"), "{text}");
    assert_eq!(fake.computer.holder(), None);
}

#[test]
fn whoever_shows_the_activity_hears_of_every_change() {
    let fake = Fake::new(Platform::MacOs, BACKGROUND);
    let heard = Arc::new(Mutex::new(Vec::new()));
    let (log, computer) = (heard.clone(), fake.computer.clone());
    // Reading the activity from the listener must not deadlock.
    fake.computer
        .on_change(move || log.lock().unwrap().push(computer.activity()));
    assert_eq!(fake.computer.activity(), None);
    fake.ok(observe(false));
    let activity = fake.computer.activity().expect("driving");
    assert_eq!(activity.session, fake.session);
    assert_eq!(activity.app.as_deref(), Some("TextEdit"));
    assert_eq!(activity.mode, ControlMode::Background);
    fake.computer.stop();
    assert_eq!(heard.lock().unwrap().last(), Some(&None));
}

#[test]
fn the_stop_cancels_a_running_call_and_holds_until_the_turn_ends() {
    let fake = Fake::new(Platform::MacOs, BACKGROUND);
    fake.ok(observe(false));
    fake.scenario(json!({"hang": ["click"]}));
    let computer = fake.computer.clone();
    let session = fake.session;
    let running =
        std::thread::spawn(move || computer.call(session, &json!({"action": "click", "mark": 0})));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(fake.computer.stop(), Some(fake.session));
    assert!(read(&running.join().unwrap()).0.contains("stopped"));
    assert!(fake.err(observe(false)).contains("stopped"));
    assert_eq!(fake.computer.stop(), None);
    fake.computer.turn_ended(fake.session);
    fake.scenario(json!({}));
    fake.ok(observe(false));
}

#[test]
fn a_refused_background_action_is_retried_once_in_front_on_macos_only() {
    for (platform, retried) in [(Platform::MacOs, true), (Platform::Linux, false)] {
        let fake = Fake::new(platform, BACKGROUND);
        fake.ok(observe(false));
        fake.scenario(json!({"replies": {"click": ["background_unavailable"]}}));
        let (text, error) = fake.call(json!({"action": "click", "mark": 0}));
        let modes: Vec<Value> = fake
            .sent()
            .into_iter()
            .filter(|(n, _)| n == "click")
            .map(|(_, a)| a["delivery_mode"].clone())
            .collect();
        if retried {
            assert!(!error && text.contains("used the real cursor"), "{text}");
            assert_eq!(modes, [json!("background"), json!("foreground")]);
        } else {
            assert!(error, "{text}");
            assert_eq!(modes, [json!("background")]);
        }
        fake.assert_matches_schema();
    }
}

#[test]
fn a_stale_token_is_not_retried() {
    let fake = Fake::new(Platform::MacOs, BACKGROUND);
    fake.ok(observe(false));
    fake.scenario(json!({"replies": {"click": ["stale_element_token"]}}));
    fake.err(json!({"action": "click", "mark": 0}));
    assert_eq!(fake.sent().iter().filter(|(n, _)| n == "click").count(), 1);
}

#[test]
fn real_input_puts_the_target_in_front_of_xade_first() {
    let fake = Fake::new(Platform::MacOs, FOREGROUND);
    fake.ok(observe(false));
    fake.ok(json!({"action": "key", "combo": "enter"}));
    let sent = fake.sent();
    assert_eq!(sent[sent.len() - 2].0, "bring_to_front");
    assert_eq!(sent[sent.len() - 1].1["delivery_mode"], "foreground");
    fake.assert_matches_schema();

    let stuck = Fake::new(Platform::MacOs, FOREGROUND);
    stuck.ok(observe(false));
    stuck.scenario(json!({"stuck_front": true}));
    assert!(stuck
        .err(json!({"action": "type", "text": "x"}))
        .contains("Xade Code is the front window"));
    assert!(stuck.sent().iter().all(|(n, _)| n != "type_text"));
}

#[test]
fn a_point_under_the_stop_strip_is_refused_and_one_beside_it_is_not() {
    let fake = Fake::new(Platform::MacOs, FOREGROUND);
    fake.ok(observe(true));
    // The strip over the top middle of the target, which starts at (425, 100) and shows 673
    // points in 1280 pixels: pixel (500, 20) is the screen point (688, 111).
    fake.scenario(json!({"extra_windows": [{
        "window_id": 100, "pid": std::process::id(), "app_name": "xade", "title": "Computer Use",
        "bounds": {"x": 662, "y": 100, "width": 200, "height": 40},
        "layer": 3, "z_index": 9, "is_on_screen": true
    }]}));
    let input = |name: &str| {
        let inputs = ["click", "double_click", "scroll", "drag"];
        inputs.contains(&name)
    };
    for covered in [
        json!({"action": "click", "x": 500, "y": 20}),
        json!({"action": "click", "x": 500, "y": 20, "double": true}),
        json!({"action": "scroll", "x": 500, "y": 20, "dy": 1}),
        json!({"action": "drag", "from_x": 500, "from_y": 20, "to_x": 10, "to_y": 600}),
        json!({"action": "drag", "from_x": 10, "from_y": 600, "to_x": 500, "to_y": 20}),
    ] {
        assert!(fake.err(covered).contains("under Xade Code's Stop strip"));
    }
    assert!(fake.sent().iter().all(|(name, _)| !input(name)));
    // Just left of it, and just below it.
    fake.ok(json!({"action": "click", "x": 400, "y": 20}));
    fake.ok(json!({"action": "click", "x": 500, "y": 90}));
    assert_eq!(fake.sent().iter().filter(|(n, _)| input(n)).count(), 2);
}

#[test]
fn the_user_taking_the_mouse_back_stops_foreground_control() {
    let fake = Fake::new(Platform::MacOs, FOREGROUND);
    fake.ok(observe(false));
    std::thread::sleep(Duration::from_millis(1200));
    // Input that went to Xade Code (an approval) is expected. The wide margin keeps a slow machine
    // from reading it as newer than the approval.
    *fake.idle.lock().unwrap() = 0.9;
    fake.computer.expect_input();
    fake.ok(json!({"action": "key", "combo": "tab"}));
    std::thread::sleep(Duration::from_millis(500));
    *fake.idle.lock().unwrap() = 0.0;
    assert!(fake
        .err(json!({"action": "key", "combo": "tab"}))
        .contains("stopped"));
    assert_eq!(fake.computer.holder(), None);
}

#[test]
fn the_bridge_protocol_needs_the_sessions_own_token() {
    let fake = Fake::new(Platform::MacOs, BACKGROUND);
    let other = SessionId::new();
    let spec = fake.computer.enable(fake.session, BACKGROUND).unwrap();
    assert_eq!(spec.args, ["--mcp-computer"]);
    let env = |spec: &xade_core::McpSpec, name: &str| {
        spec.env.iter().find(|(k, _)| k == name).unwrap().1.clone()
    };
    let other_spec = fake.computer.enable(other, BACKGROUND).unwrap();
    let port: u16 = env(&spec, "XADE_COMPUTER_PORT").parse().unwrap();
    let ask = |token: &str, session: &str| -> Vec<String> {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let hello = json!({"auth": token, "session_id": session});
        writeln!(stream, "{hello}").unwrap();
        let request = json!({"arguments": {"action": "wait", "ms": 1}});
        // A refused connection may already be closed.
        let _ = writeln!(stream, "{request}");
        let mut answers = Vec::new();
        for _ in 0..2 {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                break;
            }
            answers.push(line);
        }
        answers
    };
    let token = env(&spec, "XADE_COMPUTER_TOKEN");
    let session = env(&spec, "XADE_COMPUTER_SESSION");
    let answers = ask(&token, &session);
    assert!(answers[1].contains("ok; waited"), "{answers:?}");
    assert!(ask("wrong", &session).is_empty());
    assert!(ask(&env(&other_spec, "XADE_COMPUTER_TOKEN"), &session).is_empty());
}

#[test]
fn the_daemon_runs_with_telemetry_off_and_stops_on_shutdown() {
    let fake = Fake::new(Platform::MacOs, BACKGROUND);
    let up = fake.dir.path().join("up");
    assert!(up.exists());
    fake.computer.shutdown();
    assert!(!up.exists());
    let spawns = lines(&fake.dir.path().join("spawns.jsonl"));
    let commands: Vec<&str> = spawns
        .iter()
        .map(|s| s["args"][0].as_str().unwrap())
        .collect();
    for command in ["serve", "status", "mcp", "stop"] {
        assert!(commands.contains(&command), "{commands:?}");
    }
    assert!(spawns
        .iter()
        .all(|s| s["telemetry"] == "0" && s["updates"] == "0"));
}
