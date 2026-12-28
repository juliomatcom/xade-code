//! The Computer Use clip: a session is allowed to use the computer, then posts a release note in
//! a chat app beside Xade Code while the Stop strip is up. The app is real; the model is scripted, the
//! driver is the fake one and the chat app is made up and drawn here. Nothing on this machine is
//! read or touched.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use egui::{pos2, vec2, Color32, CornerRadius, Event, Key, Modifiers, Pos2, Rect, RichText};
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use image::{imageops, Rgba, RgbaImage};
use serde_json::json;
use xade::i18n::EN;
use xade::icons;
use xade_computer::{ComputerController, ControlMode, Driver, Host, Platform, Settings};
use xade_core::{AgentProvider, ProviderId, SessionId};

use crate::provider::{DemoProvider, Stage, SOLO};
use crate::stage::{Camera, FPS, SCALE};
use crate::story::{isolate, shop};
use crate::voice::Mic;

/// Xade Code's window, at the top left of the screen.
const XADE: [f32; 2] = [1280.0, 1017.0];
/// The screen, in the video's shape: Xade Code and the chat app side by side.
const DESKTOP: [f32; 2] = [1860.0, 1017.0];
const CHAT: [f32; 2] = [540.0, 880.0];
const CHAT_AT: [f32; 2] = [1300.0, 70.0];
const PACE: f32 = 1.05;
/// Story frames each step stays on screen, so its caption can be read.
const HOLD: u32 = 22;

const APP: &str = "Team Chat";
const PROMPT: &str = "Post the v0.22.0 release note to #releases in Team Chat";
const NOTE: &str =
    "Xade Code v0.22.0 is out: Computer Use. A session can now read, click and type \
                    in your apps, with approvals and a Stop shortcut.";
const TOOL: &str = "mcp__xade_computer__computer";

/// What the made-up chat app shows.
#[derive(Default)]
struct Chat {
    focused: bool,
    draft: String,
    sent: bool,
}

const INK: Color32 = Color32::from_rgb(0x1d, 0x1f, 0x23);
const FAINT: Color32 = Color32::from_rgb(0x74, 0x7b, 0x86);
const RAIL: Color32 = Color32::from_rgb(0x2b, 0x2f, 0x4a);
const BLUE: Color32 = Color32::from_rgb(0x3b, 0x66, 0xd9);
const LINE: Color32 = Color32::from_rgb(0xdd, 0xe0, 0xe6);

fn message(ui: &mut egui::Ui, who: &str, color: Color32, when: &str, text: &str) {
    ui.horizontal_top(|ui| {
        let (avatar, _) = ui.allocate_exact_size(vec2(32.0, 32.0), egui::Sense::hover());
        ui.painter()
            .rect_filled(avatar, CornerRadius::same(8), color);
        ui.painter().text(
            avatar.center(),
            egui::Align2::CENTER_CENTER,
            &who[..1],
            egui::FontId::proportional(15.0),
            Color32::WHITE,
        );
        ui.add_space(8.0);
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(who).strong().color(INK).size(14.0));
                ui.label(RichText::new(when).color(FAINT).size(11.0));
            });
            ui.add(egui::Label::new(RichText::new(text).color(INK).size(14.0)).wrap());
        });
    });
    ui.add_space(16.0);
}

fn draw_chat(ui: &mut egui::Ui, chat: &Chat) {
    let all = Rect::from_min_size(Pos2::ZERO, vec2(CHAT[0], CHAT[1]));
    let painter = ui.painter().clone();
    painter.rect_filled(all, 0.0, Color32::WHITE);
    // The window's own title bar.
    let bar = Rect::from_min_size(all.min, vec2(CHAT[0], 36.0));
    painter.rect_filled(bar, 0.0, Color32::from_rgb(0xec, 0xee, 0xf2));
    for (i, color) in [(0xff, 0x5f, 0x57), (0xfe, 0xbc, 0x2e), (0x28, 0xc8, 0x40)]
        .into_iter()
        .enumerate()
    {
        let center = pos2(18.0 + 20.0 * i as f32, bar.center().y);
        painter.circle_filled(center, 6.0, Color32::from_rgb(color.0, color.1, color.2));
    }
    painter.text(
        bar.center(),
        egui::Align2::CENTER_CENTER,
        APP,
        egui::FontId::proportional(13.0),
        INK,
    );
    let rail = Rect::from_min_max(pos2(0.0, 36.0), pos2(132.0, CHAT[1]));
    painter.rect_filled(rail, 0.0, RAIL);
    for (i, name) in ["# general", "# releases", "# design", "# support"]
        .into_iter()
        .enumerate()
    {
        let row = Rect::from_min_size(pos2(8.0, 56.0 + 34.0 * i as f32), vec2(116.0, 28.0));
        if name == "# releases" {
            painter.rect_filled(row, CornerRadius::same(6), BLUE);
        }
        painter.text(
            row.left_center() + vec2(10.0, 0.0),
            egui::Align2::LEFT_CENTER,
            name,
            egui::FontId::proportional(13.0),
            Color32::WHITE,
        );
    }
    painter.text(
        pos2(152.0, 62.0),
        egui::Align2::LEFT_CENTER,
        "# releases",
        egui::FontId::proportional(17.0),
        INK,
    );
    painter.hline(132.0..=CHAT[0], 84.0, egui::Stroke::new(1.0, LINE));

    let feed = Rect::from_min_max(pos2(152.0, 104.0), pos2(CHAT[0] - 18.0, CHAT[1] - 150.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(feed), |ui| {
        let green = Color32::from_rgb(0x1f, 0x8a, 0x70);
        let plum = Color32::from_rgb(0x8a, 0x4f, 0x9e);
        message(
            ui,
            "Priya",
            green,
            "09:12",
            "The changelog for 0.22.0 is merged.",
        );
        message(
            ui,
            "Sam",
            plum,
            "09:30",
            "Nice. The release note still needs posting.",
        );
        if chat.sent {
            message(ui, "You", BLUE, "09:31", NOTE);
        }
    });

    let composer = Rect::from_min_max(
        pos2(150.0, CHAT[1] - 134.0),
        pos2(CHAT[0] - 16.0, CHAT[1] - 18.0),
    );
    let stroke = if chat.focused {
        egui::Stroke::new(2.0, BLUE)
    } else {
        egui::Stroke::new(1.0, LINE)
    };
    painter.rect(
        composer,
        CornerRadius::same(10),
        Color32::WHITE,
        stroke,
        egui::StrokeKind::Inside,
    );
    let text = Rect::from_min_max(
        composer.min + vec2(12.0, 10.0),
        composer.max - vec2(12.0, 40.0),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(text), |ui| {
        let shown = if chat.draft.is_empty() {
            RichText::new("Message #releases").color(FAINT)
        } else {
            RichText::new(chat.draft.as_str()).color(INK)
        };
        ui.add(egui::Label::new(shown.size(14.0)).wrap());
    });
    let send = Rect::from_min_size(composer.max - vec2(74.0, 36.0), vec2(62.0, 26.0));
    painter.rect_filled(send, CornerRadius::same(6), BLUE);
    painter.text(
        send.center(),
        egui::Align2::CENTER_CENTER,
        "Send",
        egui::FontId::proportional(13.0),
        Color32::WHITE,
    );
}

/// The chat window's pixels, redrawn when `chat` changed.
struct ChatWindow {
    ui: Harness<'static>,
    version: Rc<RefCell<u32>>,
    drawn: Option<(u32, RgbaImage)>,
}

impl ChatWindow {
    fn image(&mut self) -> &RgbaImage {
        let version = *self.version.borrow();
        if self.drawn.as_ref().is_none_or(|(v, _)| *v != version) {
            self.ui.step();
            let image = self.ui.render().expect("render the chat app");
            self.drawn = Some((version, image));
        }
        &self.drawn.as_ref().expect("just drawn").1
    }
}

fn chat_window(chat: Rc<RefCell<Chat>>, version: Rc<RefCell<u32>>) -> ChatWindow {
    let ui = Harness::builder()
        .with_size(CHAT)
        .with_pixels_per_point(SCALE)
        .wgpu()
        .build_ui(move |ui| {
            ui.ctx().set_visuals(egui::Visuals::light());
            draw_chat(ui, &chat.borrow());
        });
    ChatWindow {
        ui,
        version,
        drawn: None,
    }
}

/// The screen around the app: a plain backdrop with the chat window and its shadow.
fn desktop(mut chat: ChatWindow) -> crate::stage::Compose {
    let px = |points: f32| (points * SCALE).round() as u32;
    let mut backdrop = RgbaImage::from_pixel(
        px(DESKTOP[0]),
        px(DESKTOP[1]),
        Rgba([0x23, 0x2a, 0x33, 0xff]),
    );
    for spread in (1..=10).rev() {
        let grow = spread as f32;
        let shade = RgbaImage::from_pixel(
            px(CHAT[0] + 2.0 * grow),
            px(CHAT[1] + 2.0 * grow),
            Rgba([0, 0, 0, 14]),
        );
        imageops::overlay(
            &mut backdrop,
            &shade,
            i64::from(px(CHAT_AT[0] - grow)),
            i64::from(px(CHAT_AT[1] - grow + 4.0)),
        );
    }
    Box::new(move |xade| {
        let mut screen = backdrop.clone();
        imageops::replace(&mut screen, &xade, 0, 0);
        let (x, y) = (px(CHAT_AT[0]), px(CHAT_AT[1]));
        imageops::replace(&mut screen, chat.image(), i64::from(x), i64::from(y));
        screen
    })
}

fn python() -> PathBuf {
    // Not Apple's `/usr/bin/python3` shim when a direct binary exists.
    ["/opt/homebrew/bin/python3", "/usr/local/bin/python3"]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.exists())
        .unwrap_or_else(|| "python3".into())
}

/// The fake driver, listing the chat app as a window.
fn computer(dir: &Path) -> ComputerController {
    std::fs::create_dir_all(dir).unwrap();
    let window = json!({"extra_windows": [{
        "window_id": 50, "pid": 600, "app_name": APP, "title": "#releases",
        "bounds": {"x": 1300, "y": 70, "width": 540, "height": 880},
        "layer": 0, "z_index": 5, "is_on_screen": true,
    }]});
    std::fs::write(dir.join("scenario.json"), window.to_string()).unwrap();
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../crates/computer/tests/fake_cua_driver.py"
    );
    let driver = Driver {
        program: python(),
        prefix: vec![
            script.into(),
            "--fake-dir".into(),
            dir.to_string_lossy().into_owned(),
        ],
        app: None,
    };
    let host = Host {
        platform: Platform::MacOs,
        own_pids: Box::new(|| vec![std::process::id()]),
        idle_seconds: Box::new(|| None),
    };
    ComputerController::with(dir, Some(driver), host)
}

/// One real `computer` call; returns the controller's answer.
fn drive(
    computer: &ComputerController,
    session: SessionId,
    arguments: serde_json::Value,
) -> String {
    let result = computer.call(session, &arguments);
    assert!(result.get("isError").is_none(), "{arguments}: {result}");
    result["content"][0]["text"]
        .as_str()
        .expect("text")
        .to_string()
}

fn observe(computer: &ComputerController, session: SessionId) {
    drive(computer, session, json!({"action": "observe", "app": APP}));
}

fn stop_label() -> String {
    let chord = if cfg!(target_os = "macos") {
        "⌃⌥⇧K"
    } else {
        "Ctrl+Alt+Shift+K"
    };
    (EN.agents.computer_stop)(chord)
}

/// Without real windows the strip is drawn inside the app, wherever egui puts it: drag it to the
/// top centre once, off camera, and it stays there.
fn place_strip(cam: &mut Camera, computer: &ComputerController) {
    let other = SessionId::new();
    let settings = Settings {
        mode: ControlMode::Background,
        allow_screenshots: true,
    };
    computer.enable(other, settings).expect("enable");
    observe(computer, other);
    cam.run_until_ui("the strip", |c| {
        c.ui.query_by_label(&stop_label()).is_some()
    });
    cam.run(10);
    let button = cam.ui.get_by_label(&stop_label()).rect();
    // Its right margin is bare frame: dragging there moves the window.
    let from = pos2(button.max.x + 4.0, button.center().y);
    let center = pos2(button.max.x + 9.0 - 230.0, button.center().y);
    let delta = pos2(XADE[0] / 2.0, 24.0) - center;
    cam.ui.event(Event::PointerMoved(from));
    cam.run(2);
    let press = |pos: Pos2, pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    cam.ui.event(press(from, true));
    cam.run(2);
    for step in 1..=8 {
        let at = from + delta * (step as f32 / 8.0);
        cam.ui.event(Event::PointerMoved(at));
        cam.run(1);
    }
    cam.ui.event(press(from + delta, false));
    cam.run(4);
    cam.ui.remove_cursor();
    computer.forget(other);
    cam.run(5);
}

pub fn record(out: &Path) {
    std::fs::create_dir_all(out).unwrap();
    isolate();
    // Under the target dir, not the system temp dir: imports skip temp dirs.
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("demo-computer");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let root = std::fs::canonicalize(root).unwrap();
    let workspace = shop(&root);

    let stage = Arc::new(Stage::default());
    let providers: Vec<Arc<dyn AgentProvider>> = vec![Arc::new(DemoProvider {
        id: ProviderId::Claude,
        stage: stage.clone(),
        history: Vec::new(),
        computer: true,
    })];
    let computer = computer(&root.join("driver"));
    let (_rt, mut launch) = xade::backend_with(&root.join("data"), providers).expect("backend");
    launch.computer = Some(computer.clone());
    let mic = Mic::default();
    launch.voice = Some(mic.fakes());
    let folder = workspace.clone();
    let ui = Harness::builder()
        .with_size(XADE)
        .with_pixels_per_point(SCALE)
        .with_step_dt(1.0 / FPS as f32)
        .with_max_steps(16)
        .with_accessibility_check(false)
        // The camera paints its own pointer.
        .with_render_cursor(false)
        .wgpu()
        .build_eframe(|cc| launch.into_app(cc, Some(folder)));

    let chat = Rc::new(RefCell::new(Chat::default()));
    let version = Rc::new(RefCell::new(0));
    let window = chat_window(chat.clone(), version.clone());
    let mut cam = Camera::new(ui, stage, workspace, mic);
    cam.desktop(vec2(DESKTOP[0], DESKTOP[1]), PACE, desktop(window));
    cam.pointer = pos2(760.0, 560.0);
    let act = |change: &dyn Fn(&mut Chat)| {
        change(&mut chat.borrow_mut());
        *version.borrow_mut() += 1;
    };

    // Off camera: the session runs on Auto and the strip knows its place.
    let auto_off = icons::with(icons::AUTO, "Auto: OFF");
    cam.run_until_ui("the workspace's session window", |c| {
        c.ui.query_by_label(&auto_off).is_some()
    });
    cam.run(20);
    cam.click(&auto_off);
    place_strip(&mut cam, &computer);

    cam.roll(&out.join("computer-use-master.mp4"));
    cam.beat("Turn on Computer Use for this session");
    cam.run(14);
    cam.click_containing(EN.agents.computer_pill_off);
    cam.run_until_ui("the driver check", |c| {
        c.ui.query_by_label(&(EN.agents.computer_ready)(xade_computer::VERSION))
            .is_some()
    });
    cam.run(3);
    cam.beat("The dialog: security rating, Background mode, screenshots");
    cam.run(40);
    cam.click(EN.agents.computer_enable);
    cam.off_camera(|cam| {
        cam.run_until_ui("Computer Use to turn on", |c| {
            c.ui.query_by_label_contains(EN.agents.computer_pill_on)
                .is_some()
        });
    });
    cam.beat("Enabled: the session's button turns amber");
    cam.run(28);

    let input = cam
        .ui
        .get_by_role(egui::accesskit::Role::MultilineTextInput)
        .rect()
        .center();
    cam.beat("Ask for the task");
    cam.click_at(input);
    cam.dictate(None, PROMPT);
    cam.run(10);
    cam.press(Modifiers::COMMAND, Key::Enter);
    cam.await_prompt(SOLO, 1);

    let session = *cam.ui.state().sessions.keys().next().expect("a session");
    let t = cam.now();
    let t = cam.think(t, SOLO, 8, 60);
    cam.run_until(t);
    // The real controller takes the lease, so the strip is the app's own.
    observe(&computer, session);
    // The person keeps their pointer: Background mode does not take it.
    cam.point_at(pos2(330.0, 260.0));
    // Each step is a real call; the chat card shows what the controller answered. A short line
    // before each one, as a model writes, shows what it is doing.
    let step =
        |cam: &mut Camera, saying: &str, arguments: serde_json::Value, seen: Option<&str>| {
            let t = cam.stream(cam.now(), SOLO, saying, 5);
            let t = cam.say(t, SOLO, saying, None);
            cam.run_until(t);
            let answer = match seen {
                // The fake driver's element list is not the chat app's.
                Some(seen) => {
                    observe(&computer, session);
                    seen.to_string()
                }
                None => drive(&computer, session, arguments.clone()),
            };
            cam.tool(cam.now(), SOLO, TOOL, arguments.to_string(), &answer, 8)
        };
    let seen = "Target: Team Chat — #releases\n[0] textfield \"Message #releases\"\n\
                [1] button \"Send\"";
    cam.beat("observe: read the Team Chat window");
    let t = step(
        &mut cam,
        "Reading the Team Chat window.",
        json!({"action": "observe", "app": APP}),
        Some(seen),
    );
    cam.run_until(t + HOLD);
    cam.beat("click: the message box");
    let t = step(
        &mut cam,
        "Clicking the message box.",
        json!({"action": "click", "mark": 0}),
        None,
    );
    act(&|c| c.focused = true);
    cam.run_until(t + HOLD);
    cam.beat("type: the release note");
    let t = step(
        &mut cam,
        "Typing the release note.",
        json!({"action": "type", "text": NOTE}),
        None,
    );
    // Accessibility typing lands in a few chunks, not key by key.
    let chars: Vec<char> = NOTE.chars().collect();
    for end in [chars.len() / 3, 2 * chars.len() / 3, chars.len()] {
        act(&|c| c.draft = chars[..end].iter().collect());
        cam.run(4);
    }
    cam.run_until(t + HOLD - 6);
    cam.beat("key: Enter sends it");
    let t = step(
        &mut cam,
        "Pressing Enter to send it.",
        json!({"action": "key", "combo": "enter"}),
        None,
    );
    act(&|c| {
        c.sent = true;
        c.focused = false;
        c.draft.clear();
    });
    cam.run_until(t + HOLD);
    cam.beat("Done: the agent reports back");
    let reply = "Posted the v0.22.0 release note to #releases in Team Chat.";
    let t = cam.stream(cam.now(), SOLO, reply, 4);
    let t = cam.say(t, SOLO, reply, None);
    let t = cam.done(t + 8, SOLO, 18_000);
    cam.run_until(t + 30);
    cam.cut();
    computer.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}
