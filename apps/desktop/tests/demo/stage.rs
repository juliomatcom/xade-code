//! The camera: steps the app one video frame at a time, plays the scheduled model events and
//! pipes each rendered frame, through the lens, to ffmpeg.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{pos2, vec2, Event, Key, Modifiers, Pos2, Rect, Vec2};
use egui_kittest::kittest::NodeT;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use xade::i18n::EN;
use xade::App;
use xade_core::{ProviderEvent, UsageTotals};

use crate::provider::Stage;
use crate::voice::{Mic, WORDS_PER_SEC};
use crate::{cursor, lens};

pub const FPS: u32 = 30;
/// Logical window size, wide enough for the top bar to show all three quotas. Frames are
/// rendered at `SCALE` times this, which the lens downscales to the video's size.
pub const SIZE: [f32; 2] = [1920.0, 1080.0];
pub const SCALE: f32 = 3.0;
/// The video's size in pixels.
pub const VIDEO: [usize; 2] = [2560, 1440];
/// Video frames per story frame: stretches the story to a pace a viewer can follow. The app's own
/// animations keep their speed.
const PACE: f32 = 1.6;
/// How long a click's ring spreads, in video frames.
const RING_FRAMES: u32 = 12;

enum Cue {
    Model(&'static str, ProviderEvent),
    /// Writes a file into the workspace, so the turn's diff and git status are real.
    File(&'static str, &'static str),
}

/// Turns the app's rendered frame into a frame of the whole screen.
pub type Compose = Box<dyn FnMut(image::RgbaImage) -> image::RgbaImage>;

/// The pointer on its way to a target.
struct Glide {
    from: Pos2,
    to: Pos2,
    start: u32,
    frames: u32,
}

fn ease(t: f32) -> f32 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

/// The whole window, in logical points.
fn full_view() -> Rect {
    Rect::from_min_size(pos2(0.0, 0.0), vec2(SIZE[0], SIZE[1]))
}

pub struct Camera {
    pub ui: Harness<'static, App>,
    pub stage: Arc<Stage>,
    workspace: PathBuf,
    cues: BTreeMap<u32, Vec<Cue>>,
    frame: u32,
    encoder: Option<Child>,
    tools: u32,
    /// Video frames played; `frame` counts story frames.
    shot: u32,
    owed: f32,
    pub pointer: Pos2,
    glide: Option<Glide>,
    /// Where and on which video frame the last click landed.
    clicked: Option<(Pos2, u32)>,
    /// The screen the lens looks at: the app's window, or a desktop it sits on.
    full: Rect,
    compose: Option<Compose>,
    pace: f32,
    /// Video frames written so far, and the scenes marked among them.
    taped: u32,
    beats: Vec<(u32, &'static str)>,
    master: Option<PathBuf>,
    mic: Mic,
}

impl Camera {
    pub fn new(ui: Harness<'static, App>, stage: Arc<Stage>, workspace: PathBuf, mic: Mic) -> Self {
        Self {
            ui,
            stage,
            workspace,
            mic,
            cues: BTreeMap::new(),
            frame: 0,
            encoder: None,
            tools: 0,
            shot: 0,
            owed: 0.0,
            pointer: pos2(SIZE[0] * 0.55, SIZE[1] * 0.6),
            glide: None,
            clicked: None,
            full: full_view(),
            compose: None,
            pace: PACE,
            taped: 0,
            beats: Vec::new(),
            master: None,
        }
    }

    /// Films a desktop of `size` points, with the app at its top left, drawn by `compose`, and
    /// plays the story at `pace` video frames per story frame.
    pub fn desktop(&mut self, size: Vec2, pace: f32, compose: Compose) {
        self.full = Rect::from_min_size(Pos2::ZERO, size);
        self.compose = Some(compose);
        self.pace = pace;
    }

    /// Starts piping every later frame into a near-lossless master video.
    pub fn roll(&mut self, master: &Path) {
        let [w, h] = VIDEO;
        // The demo narrows `PATH`, so the script passes where ffmpeg is.
        let ffmpeg = std::env::var_os("XADE_DEMO_FFMPEG").unwrap_or_else(|| "ffmpeg".into());
        let child = Command::new(ffmpeg)
            .args(["-y", "-loglevel", "error", "-f", "rawvideo"])
            .args(["-pix_fmt", "rgba", "-s", &format!("{w}x{h}")])
            .args(["-r", &FPS.to_string(), "-i", "-"])
            .args(["-c:v", "libx264", "-preset", "veryfast", "-crf", "8"])
            .args(["-pix_fmt", "yuv444p"])
            .arg(master)
            .stdin(Stdio::piped())
            .spawn()
            .expect("ffmpeg is installed");
        self.encoder = Some(child);
        self.master = Some(master.to_path_buf());
    }

    /// Marks the start of a scene, for captions timed to the video.
    pub fn beat(&mut self, name: &'static str) {
        self.beats.push((self.taped, name));
    }

    /// Plays what `act` does without recording it.
    pub fn off_camera(&mut self, act: impl FnOnce(&mut Self)) {
        let encoder = self.encoder.take();
        act(self);
        self.encoder = encoder;
    }

    pub fn cut(&mut self) {
        if let Some(mut child) = self.encoder.take() {
            drop(child.stdin.take());
            assert!(child.wait().unwrap().success(), "ffmpeg failed");
            self.write_beats();
        }
    }

    /// `<video>.beats.txt`: each scene's start and end in seconds, and its name.
    fn write_beats(&self) {
        let Some(master) = &self.master else { return };
        let seconds = |frames: u32| frames as f32 / FPS as f32;
        let ends = self.beats.iter().skip(1).map(|(at, _)| *at);
        let lines: String = self
            .beats
            .iter()
            .zip(ends.chain([self.taped]))
            .map(|((start, name), end)| {
                format!("{:.2}\t{:.2}\t{name}\n", seconds(*start), seconds(end))
            })
            .collect();
        std::fs::write(master.with_extension("beats.txt"), lines).expect("write the beats");
    }

    pub fn now(&self) -> u32 {
        self.frame
    }

    /// Plays `frames` video frames.
    pub fn run(&mut self, frames: u32) {
        for _ in 0..frames {
            for cue in self.cues.remove(&self.frame).unwrap_or_default() {
                match cue {
                    Cue::Model(model, event) => self.stage.emit(model, event),
                    Cue::File(name, text) => {
                        let path = self.workspace.join(name);
                        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                        std::fs::write(path, text).unwrap();
                    }
                }
            }
            self.owed += if self.encoder.is_some() {
                self.pace
            } else {
                1.0
            };
            while self.owed >= 1.0 {
                self.shoot();
                self.owed -= 1.0;
            }
            self.frame += 1;
        }
    }

    /// Steps the app one video frame and, while rolling, records it.
    fn shoot(&mut self) {
        if let Some(g) = &self.glide {
            let t = ((self.shot - g.start + 1) as f32 / g.frames as f32).min(1.0);
            self.pointer = g.from + (g.to - g.from) * ease(t);
            self.ui.event(Event::PointerMoved(self.pointer));
            if t >= 1.0 {
                self.glide = None;
            }
        }
        // Gives the session actors time to carry the events to the UI's channel.
        std::thread::sleep(Duration::from_millis(12));
        self.mic.tick(self.shot);
        self.ui.step();
        if let Some(child) = &mut self.encoder {
            let mut image = self.ui.render().expect("render a frame");
            if let Some(compose) = &mut self.compose {
                image = compose(image);
            }
            let window = Rect::from_min_max(
                (self.full.min.to_vec2() * SCALE).to_pos2(),
                (self.full.max.to_vec2() * SCALE).to_pos2(),
            );
            let mut frame = lens::resample(&image, image.width() as usize, window, VIDEO);
            let zoom = VIDEO[0] as f32 / self.full.width();
            let project = |p: Pos2| ((p - self.full.min) * zoom).to_pos2();
            let scale = 1.3 * zoom.min(2.0);
            if let Some((at, shot)) = self.clicked {
                let age = (self.shot - shot) as f32 / RING_FRAMES as f32;
                if age < 1.0 {
                    cursor::ring(&mut frame, VIDEO[0], project(at), scale, age);
                }
            }
            cursor::arrow(&mut frame, VIDEO[0], project(self.pointer), scale);
            child.stdin.as_mut().unwrap().write_all(&frame).unwrap();
            self.taped += 1;
        }
        self.shot += 1;
    }

    pub fn run_until(&mut self, frame: u32) {
        self.run(frame.saturating_sub(self.frame));
    }

    /// Plays frames until `done`; the story's next cues depend on what the app did.
    pub fn run_until_ui(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let start = Instant::now();
        while !done(self) {
            assert!(
                start.elapsed() < Duration::from_secs(300),
                "timed out waiting for {what}"
            );
            self.run(1);
        }
    }

    pub fn await_prompt(&mut self, model: &'static str, count: usize) {
        self.run_until_ui(model, |c| c.stage.prompts(model) >= count);
    }

    pub fn still(&mut self, path: &Path) {
        // No hover highlight or tooltip in a still.
        self.ui.remove_cursor();
        for _ in 0..3 {
            self.ui.step();
        }
        let image = self.ui.render().expect("render a still");
        image.save(path).expect("save the still");
        if self.encoder.is_some() {
            self.ui.event(Event::PointerMoved(self.pointer));
        }
    }

    fn cue(&mut self, at: u32, cue: Cue) {
        // A cue in the past would never play.
        self.cues.entry(at.max(self.frame)).or_default().push(cue);
    }

    // Model cues. Each takes its start frame and returns the frame it ends on.

    pub fn think(&mut self, at: u32, model: &'static str, frames: u32, tokens: u64) -> u32 {
        for i in (0..frames).step_by(3) {
            let estimated_tokens = tokens * u64::from(i + 3) / u64::from(frames + 3);
            self.cue(
                at + i,
                Cue::Model(model, ProviderEvent::ThinkingProgress { estimated_tokens }),
            );
        }
        at + frames
    }

    /// Streams `text` a few characters per frame, as a model does.
    pub fn stream(&mut self, at: u32, model: &'static str, text: &str, per_frame: usize) -> u32 {
        let chars: Vec<char> = text.chars().collect();
        let mut end = at;
        for (i, chunk) in chars.chunks(per_frame).enumerate() {
            end = at + i as u32;
            let delta = ProviderEvent::TextDelta(chunk.iter().collect());
            self.cue(end, Cue::Model(model, delta));
        }
        end + 1
    }

    /// Finalizes a block: `text`, plus a `<broadcast>` to the team when given.
    pub fn say(
        &mut self,
        at: u32,
        model: &'static str,
        text: &str,
        broadcast: Option<&str>,
    ) -> u32 {
        let mut text = text.to_string();
        if let Some(b) = broadcast {
            text.push_str(&format!("\n\n<broadcast>\n{b}\n</broadcast>"));
        }
        self.cue(at, Cue::Model(model, ProviderEvent::AssistantText { text }));
        at + 1
    }

    /// A tool call that runs for `frames` and then returns `output`.
    pub fn tool(
        &mut self,
        at: u32,
        model: &'static str,
        name: &str,
        input_json: String,
        output: &str,
        frames: u32,
    ) -> u32 {
        let id = self.tool_start(at, model, name, input_json);
        self.tool_end(at + frames, model, id, output, None);
        at + frames + 2
    }

    /// A shell command that exits with 0, which is what turns a reported check green.
    pub fn shell(
        &mut self,
        at: u32,
        model: &'static str,
        command: &str,
        output: &str,
        frames: u32,
    ) -> u32 {
        let input = serde_json::json!({ "command": command }).to_string();
        let id = self.tool_start(at, model, "Bash", input);
        let exit = serde_json::json!({ xade_core::SHELL_EXIT_CODE_KEY: 0 }).to_string();
        self.tool_end(at + frames, model, id, output, Some(exit));
        at + frames + 2
    }

    /// A tool call with no result yet; returns its id.
    pub fn tool_start(
        &mut self,
        at: u32,
        model: &'static str,
        name: &str,
        input_json: String,
    ) -> String {
        self.tools += 1;
        let id = format!("tool-{}", self.tools);
        self.cue(
            at,
            Cue::Model(
                model,
                ProviderEvent::ToolUse {
                    tool_use_id: id.clone(),
                    name: name.into(),
                    input_json,
                },
            ),
        );
        id
    }

    fn tool_end(
        &mut self,
        at: u32,
        model: &'static str,
        tool_use_id: String,
        output: &str,
        structured_json: Option<String>,
    ) {
        self.cue(
            at,
            Cue::Model(
                model,
                ProviderEvent::ToolResult {
                    tool_use_id,
                    output: output.into(),
                    is_error: false,
                    structured_json,
                },
            ),
        );
    }

    /// An `Edit` or `Write` call that really changes the file.
    pub fn edit(
        &mut self,
        at: u32,
        model: &'static str,
        file: &'static str,
        text: &'static str,
        frames: u32,
    ) -> u32 {
        self.cue(at + frames - 1, Cue::File(file, text));
        let input = serde_json::json!({ "file_path": file, "content": text }).to_string();
        self.tool(at, model, "Write", input, "ok", frames)
    }

    /// An `Edit` call that really changes the file from `old` to `new`.
    pub fn patch(
        &mut self,
        at: u32,
        model: &'static str,
        file: &'static str,
        old: &str,
        new: &'static str,
        frames: u32,
    ) -> u32 {
        self.cue(at + frames - 1, Cue::File(file, new));
        let input = serde_json::json!({
            "file_path": file, "old_string": old, "new_string": new,
        })
        .to_string();
        self.tool(at, model, "Edit", input, "ok", frames)
    }

    pub fn done(&mut self, at: u32, model: &'static str, context: u64) -> u32 {
        let usage = UsageTotals {
            context_tokens_used: context,
            context_window_max: 200_000,
            input_tokens: context * 6,
            output_tokens: context / 9,
            cache_read_tokens: context * 5,
            cost_usd: 0.0,
        };
        self.cue(
            at,
            Cue::Model(
                model,
                ProviderEvent::TurnComplete {
                    usage,
                    is_error: false,
                    interrupted: false,
                },
            ),
        );
        at + 1
    }

    // A person at the keyboard.

    pub fn press(&mut self, modifiers: Modifiers, key: Key) {
        self.ui.key_press_modifiers(modifiers, key);
        self.run(3);
    }

    /// Glides the pointer to `to`; off camera it just jumps there.
    pub fn point_at(&mut self, to: Pos2) {
        if self.encoder.is_none() {
            return;
        }
        let distance = (to - self.pointer).length();
        self.glide = Some(Glide {
            from: self.pointer,
            to,
            start: self.shot,
            frames: (16.0 + distance / 45.0).min(36.0) as u32,
        });
        while self.glide.is_some() {
            self.run(1);
        }
        self.run(4);
    }

    /// Moves the pointer onto `label` and shows a click there, without sending one.
    pub fn mime_click(&mut self, label: &str) {
        let to = self.ui.get_by_label(label).rect().center();
        self.point_at(to);
        self.clicked = Some((to, self.shot));
        self.run(5);
    }

    /// Clicks at `at` as a person would: on camera the pointer travels there and stays.
    pub fn click_at(&mut self, at: Pos2) {
        self.point_at(at);
        if self.encoder.is_some() {
            self.clicked = Some((at, self.shot));
        }
        self.ui.event(Event::PointerMoved(at));
        for pressed in [true, false] {
            self.ui.event(Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
            self.run(1);
        }
        self.run(3);
        if self.encoder.is_none() {
            self.ui.remove_cursor();
        }
    }

    /// Holds the button down along `path`.
    pub fn drag(&mut self, path: &[Pos2]) {
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let Some((first, rest)) = path.split_first() else {
            return;
        };
        self.point_at(*first);
        self.ui.event(button(*first, true));
        self.run(2);
        for to in rest {
            self.point_at(*to);
        }
        self.ui.event(button(self.pointer, false));
        self.run(3);
    }

    /// Right-clicks at `at`, as `click_at` clicks.
    pub fn right_click_at(&mut self, at: Pos2) {
        self.point_at(at);
        self.ui.event(Event::PointerMoved(at));
        for pressed in [true, false] {
            self.ui.event(Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            });
            self.run(1);
        }
        self.run(10);
    }

    /// Every window tab that is the active one of its pane, with where it sits.
    pub fn active_tabs(&self) -> Vec<(String, Rect)> {
        self.ui
            .get_all_by_role(egui::accesskit::Role::Tab)
            .filter(|n| NodeT::accesskit_node(n).toggled() == Some(egui::accesskit::Toggled::True))
            .map(|n| {
                (
                    NodeT::accesskit_node(&n).label().unwrap_or_default(),
                    n.rect(),
                )
            })
            .collect()
    }

    /// Right-clicks the tab that became active since `before` was taken: the window just opened.
    pub fn right_click_new_tab(&mut self, before: &[(String, Rect)]) {
        let tabs = self.active_tabs();
        let at = tabs
            .iter()
            .find(|t| !before.contains(t))
            .expect("the new tab")
            .1
            .center();
        self.right_click_at(at);
    }

    /// Right-clicks the rightmost tab of the top tab bar: the window opened last.
    pub fn right_click_last_window_tab(&mut self) {
        let tabs: Vec<_> = self
            .ui
            .get_all_by_role(egui::accesskit::Role::Tab)
            .map(|n| n.rect())
            .collect();
        let top = tabs.iter().map(|r| r.top()).fold(f32::MAX, f32::min);
        let at = tabs
            .iter()
            .filter(|r| (r.top() - top).abs() < 2.0)
            .max_by(|a, b| a.left().total_cmp(&b.left()))
            .expect("a window tab")
            .center();
        self.right_click_at(at);
    }

    pub fn click(&mut self, label: &str) {
        let at = self.ui.get_by_label(label).rect().center();
        self.click_at(at);
    }

    /// Clicks the first button labelled `label`: Claude lists two models of one name.
    pub fn click_button(&mut self, label: &str) {
        let at = self
            .ui
            .get_all_by_role_and_label(egui::accesskit::Role::Button, label)
            .next()
            .expect("the button")
            .rect()
            .center();
        self.click_at(at);
    }

    /// Clicks the widget whose label has `part` in it.
    pub fn click_containing(&mut self, part: &str) {
        let at = self.ui.get_by_label_contains(part).rect().center();
        self.click_at(at);
    }

    /// Clicks the menu row named `name`, which is labelled "name, detail".
    pub fn click_row(&mut self, name: &str) {
        let row = format!("{name}, ");
        let at = self
            .ui
            .get_all_by_role(egui::accesskit::Role::Button)
            .find(|n| {
                NodeT::accesskit_node(n)
                    .label()
                    .is_some_and(|l| l.starts_with(&row))
            })
            .expect("the menu row")
            .rect()
            .center();
        self.click_at(at);
    }

    /// Clicks the dropdown that shows `value`.
    pub fn open_dropdown(&mut self, value: &str) {
        let at = self
            .ui
            .get_all_by_role(egui::accesskit::Role::ComboBox)
            .find(|n| n.value().as_deref() == Some(value))
            .expect("the dropdown")
            .rect()
            .center();
        self.click_at(at);
    }

    /// The lowest widget labelled `label`: the latest card's.
    pub fn lowest(&self, label: &str) -> Option<Pos2> {
        self.ui
            .query_all_by_label(label)
            .map(|n| n.rect().center())
            .max_by(|a, b| a.y.total_cmp(&b.y))
    }

    /// Clicks the multi-session tab `label`, found on the same row as the "Team" tab.
    pub fn tab(&mut self, label: &str) {
        let y = self.ui.get_by_label("Team").rect().center().y;
        let at = self
            .ui
            .get_all_by_label(label)
            .find(|n| n.rect().y_range().contains(y))
            .expect("the tab")
            .rect()
            .center();
        self.click_at(at);
    }

    /// Clicks the chat box in the same column as `label`.
    pub fn focus_chat(&mut self, label: &str) {
        let x = self.ui.get_by_label(label).rect().center().x;
        let at = self
            .ui
            .get_all_by_role(egui::accesskit::Role::MultilineTextInput)
            .find(|b| b.rect().x_range().contains(x))
            .expect("a chat box in that window")
            .rect()
            .center();
        self.click_at(at);
        // Out of the way of the words about to be typed.
        self.point_at(at + Vec2::new(140.0, 46.0));
    }

    /// Speaks `words` into the chat box of the window whose `label` is given (the only one, when
    /// `None`): mic, the wave while talking, ✓, the transcribing strip, the words in the box.
    pub fn dictate(&mut self, label: Option<&str>, words: &str) {
        let w = &EN.voice;
        let inputs = self
            .ui
            .get_all_by_role(egui::accesskit::Role::MultilineTextInput);
        let input = match label {
            Some(label) => {
                let x = self.ui.get_by_label(label).rect().center().x;
                inputs.map(|b| b.rect()).find(|r| r.x_range().contains(x))
            }
            None => inputs.map(|b| b.rect()).next(),
        }
        .expect("a chat box to speak into");
        let edge = input.right_center();
        let mic = self
            .ui
            .get_all_by_label(w.mic_tip)
            .map(|b| b.rect().center())
            .min_by(|a, b| a.distance(edge).total_cmp(&b.distance(edge)))
            .expect("the microphone");
        self.mic.say(words);
        self.click_at(mic);
        self.run_until_ui("the recording", |c| {
            c.ui.query_by_label(w.stop_tip).is_some()
        });
        let frames = (words.split_whitespace().count() as f32 / WORDS_PER_SEC * FPS as f32) as u32;
        let begin = self.shot;
        while self.shot - begin < frames {
            // The wave takes a sample every 33 ms of the clock on the wall, not of the video.
            std::thread::sleep(Duration::from_millis(25));
            self.run(1);
        }
        self.click(w.stop_tip);
        self.run(20);
        self.mic.release();
        self.run_until_ui("the words", |c| {
            c.ui.query_by_label(w.transcribing).is_none()
                && c.ui.query_by_label(w.cancel_tip).is_none()
        });
        self.run(8);
    }

    pub fn type_text(&mut self, text: &str, per_frame: usize) {
        let chars: Vec<char> = text.chars().collect();
        for chunk in chars.chunks(per_frame) {
            self.ui.event(Event::Text(chunk.iter().collect()));
            self.run(1);
        }
    }
}
