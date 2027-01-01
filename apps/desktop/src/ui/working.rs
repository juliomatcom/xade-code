//! The working lines at the end of a chat: one per agent whose turn is running, from its start to
//! its end, so the chat does not jump as the agent thinks, runs tools and writes. While an agent
//! writes, its line draws nothing and keeps its space: the text already shows the work. A working
//! line's CLI icon hops in place over its shadow, squashing as it lands.

use std::time::{Duration, Instant};

use egui::text::{LayoutJob, TextFormat};
use egui::{vec2, Color32, CornerRadius, Id, Rect, RichText, Sense, Stroke};
use serde_json::Value;
use xade_core::{ProviderId, SessionId, SessionStatus};

use crate::app::SessionVm;
use crate::chat::conversation::{self, AVATAR};
use crate::chat::rich::tool_card;
use crate::settings::theme;

/// Redraw interval while a moving line is on screen.
const FRAME: Duration = Duration::from_millis(33);
/// Redraw interval while every line on screen only waits for the user: its time still counts.
const CLOCK: Duration = Duration::from_secs(1);
/// Seconds for the highlight to cross a label.
const SWEEP: f64 = 2.0;
/// Characters on each side of the highlight's center that it brightens.
const BAND: f32 = 6.0;
/// Seconds a label stays before another replaces it, so quick tools do not flicker.
const HOLD: f64 = 1.0;
/// Seconds without streamed text before a line is drawn again, so it does not blink between chunks.
const QUIET: f64 = 1.0;
/// Seconds the last lines stay after the team's last turn ends, covering a hand-off.
const LINGER: f64 = 1.0;
const ROW_GAP: f32 = 4.0;
const HOP: f32 = 9.0;
/// Seconds per hop.
const PERIOD: f64 = 0.6;
/// How far, as a share of a hop, each line's icon trails the one above it.
const TRAIL: f64 = 0.25;
/// Share of a hop after leaving the floor, and before landing, where the icon is most stretched.
const STRETCH_AT: f32 = 0.15;
const LABEL_LIMIT: usize = 48;

/// What a session's running turn is doing beyond its text, filled from its events.
#[derive(Debug, Default)]
pub struct Activity {
    started: Option<Instant>,
    /// Tool calls without a result yet, as `(call id, label)`.
    tools: Vec<(String, String)>,
}

impl Activity {
    pub fn turn_started() -> Self {
        Self {
            started: Some(Instant::now()),
            tools: Vec::new(),
        }
    }

    pub fn tool_started(&mut self, id: &str, name: &str, input_json: &str) {
        self.tools
            .push((id.to_string(), tool_label(name, input_json)));
    }

    pub fn tool_ended(&mut self, id: &str) {
        self.tools.retain(|(call, _)| call != id);
    }

    pub fn clear_tools(&mut self) {
        self.tools.clear();
    }
}

/// A command as typed, or the tool's name with its file's name.
fn tool_label(name: &str, input_json: &str) -> String {
    let input: Option<Value> = serde_json::from_str(input_json).ok();
    let field = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| input.as_ref()?.get(k)?.as_str())
            .filter(|v| !v.is_empty())
    };
    if let Some(command) = field(&["command"]) {
        let first = command.lines().map(str::trim).find(|l| !l.is_empty());
        return clip(first.unwrap_or_default());
    }
    let name = tool_card::display_name(name);
    let name = name.rsplit("__").next().unwrap_or(name);
    match field(&["file_path", "notebook_path", "path", "filePath", "Path"]) {
        Some(path) => {
            let file = path.rsplit(['/', '\\']).find(|part| !part.is_empty());
            clip(&format!("{name} {}", file.unwrap_or(path)))
        }
        None => clip(name),
    }
}

fn clip(s: &str) -> String {
    match s.char_indices().nth(LABEL_LIMIT) {
        Some((end, _)) => format!("{}\u{2026}", &s[..end]),
        None => s.to_string(),
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Doing {
    /// Blocked on the user's approval or answer.
    Waiting,
    /// What the provider itself says it is doing.
    Said(String),
    Tool(String),
    Thinking,
    Working,
    Reviewing,
}

impl Doing {
    fn text(&self) -> String {
        let t = &crate::i18n::t().chat;
        match self {
            Doing::Waiting => t.working_waiting.to_string(),
            Doing::Said(text) | Doing::Tool(text) => text.clone(),
            Doing::Thinking => t.working_thinking.to_string(),
            Doing::Working => t.working_busy.to_string(),
            Doing::Reviewing => t.working_reviewing.to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Line {
    /// `None` for the reviewer of a single chat.
    session: Option<SessionId>,
    provider: ProviderId,
    handle: Option<String>,
    role: Option<String>,
    doing: Doing,
    /// Text is streaming.
    writing: bool,
    started: Option<Instant>,
}

impl Line {
    /// The line of a session whose turn is running or whose provider reports something, `None`
    /// otherwise.
    pub fn of(vm: &SessionVm) -> Option<Line> {
        let doing = match vm.status {
            SessionStatus::NeedsApproval => Doing::Waiting,
            SessionStatus::Streaming => {
                if let Some(text) = &vm.status_text {
                    Doing::Said(clip(text))
                } else if let Some((_, label)) = vm.activity.tools.last() {
                    Doing::Tool(label.clone())
                } else if vm.thinking_tokens.is_some() {
                    Doing::Thinking
                } else {
                    Doing::Working
                }
            }
            // A local model can load before any turn runs.
            SessionStatus::Idle | SessionStatus::Starting => {
                Doing::Said(clip(vm.status_text.as_deref()?))
            }
            _ => return None,
        };
        let running = matches!(
            vm.status,
            SessionStatus::Streaming | SessionStatus::NeedsApproval
        );
        Some(Line {
            session: Some(vm.session.id),
            provider: vm.session.provider_id,
            handle: None,
            role: None,
            doing,
            writing: vm.status == SessionStatus::Streaming && !vm.live_text.is_empty(),
            started: vm.activity.started.filter(|_| running),
        })
    }

    /// The line of the provider reviewing a single chat's changes.
    pub fn reviewer(provider: ProviderId) -> Line {
        Line {
            session: None,
            provider,
            handle: None,
            role: None,
            doing: Doing::Reviewing,
            writing: false,
            started: None,
        }
    }

    /// Names the line after a team member.
    pub fn member(mut self, handle: &str, role: Option<String>) -> Line {
        self.handle = Some(handle.to_string());
        self.role = role;
        self
    }
}

/// What one chat's lines remember between frames.
#[derive(Debug, Clone, Default)]
struct Shown {
    lines: Vec<Line>,
    /// Which of `lines` were last left undrawn.
    blank: Vec<bool>,
    /// The most lines at once since the chat was last idle: their space is kept.
    rows: usize,
    seen: f64,
    idle_since: Option<f64>,
}

/// Draws the lines, nothing when no turn runs. With `linger`, the last lines stay for a moment
/// after the last turn ends, so a hand-off between agents leaves no gap. It asks for frames only
/// while on screen.
pub fn show(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    lines: Vec<Line>,
    linger: bool,
) {
    let id = Id::unique(("working_lines", id));
    let now = ui.input(|i| i.time);
    let mut shown: Shown = ui.data_mut(|d| d.get_temp(id)).unwrap_or_default();
    if now - shown.seen > LINGER {
        shown = Shown::default();
    }
    shown.seen = now;
    if !lines.is_empty() {
        shown.rows = shown.rows.max(lines.len());
        shown.lines = lines;
        shown.idle_since = None;
    } else if !linger
        || shown.lines.is_empty()
        || now - *shown.idle_since.get_or_insert(now) >= LINGER
    {
        ui.data_mut(|d| d.remove::<Shown>(id));
        return;
    }
    // After the last turn the lines stay as they were: none appears, and one more frame ends it.
    let linger_left = shown
        .idle_since
        .map(|since| Duration::from_secs_f64((LINGER - (now - since)).max(0.0)));
    shown.blank.resize(shown.lines.len(), false);
    // One height for a drawn, an off-screen and an empty row, whatever the chat's font size.
    let height = AVATAR.max(ui.text_style_height(&egui::TextStyle::Body) + 2.0);
    let mut redraw = linger_left;
    crate::settings::background::backed(ui, |ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = ROW_GAP;
            for (i, (line, blank)) in shown.lines.iter().zip(&mut shown.blank).enumerate() {
                let quiet_in = match linger_left {
                    Some(_) => blank.then_some(None),
                    None => {
                        let hidden = hidden(ui, line, now);
                        *blank = hidden.is_some();
                        hidden
                    }
                };
                let after = match quiet_in {
                    Some(after) => {
                        ui.allocate_space(vec2(AVATAR, height));
                        after
                    }
                    None => row(ui, line, i, now, height),
                };
                if let Some(after) = after {
                    redraw = Some(redraw.map_or(after, |r| r.min(after)));
                }
            }
            for _ in shown.lines.len()..shown.rows {
                ui.allocate_space(vec2(AVATAR, height));
            }
        });
    });
    ui.data_mut(|d| d.insert_temp(id, shown));
    if let Some(after) = redraw {
        ui.ctx().request_repaint_after(after);
    }
}

/// Whether a line is left undrawn, and when to look again: while its agent writes, then for the
/// rest of `QUIET`. A wait for the user shows at once.
fn hidden(ui: &egui::Ui, line: &Line, now: f64) -> Option<Option<Duration>> {
    let id = Id::unique(("working_wrote", line.session));
    if line.writing {
        ui.data_mut(|d| d.insert_temp(id, (now, line.started)));
        // A stalled stream sends nothing, and the lines' state must not look abandoned.
        return Some(Some(Duration::from_secs_f64(LINGER / 2.0)));
    }
    let (wrote, turn): (f64, Option<Instant>) = ui.data_mut(|d| d.get_temp(id))?;
    let left = QUIET - (now - wrote);
    (turn == line.started && left > 0.0 && line.doing != Doing::Waiting)
        .then(|| Some(Duration::from_secs_f64(left)))
}

/// The icon of line `i` at time `t`, hopping from where it rests: squashed on the floor, stretched
/// just off it. With it, how high it is, from 0 to 1.
fn hop(rest: Rect, t: f64, i: usize) -> (Rect, f32) {
    let p = (t / PERIOD - i as f64 * TRAIL).rem_euclid(1.0) as f32;
    let up = 4.0 * p * (1.0 - p);
    // The rise and the fall mirror each other.
    let from_floor = p.min(1.0 - p);
    let (wide, tall) = if from_floor < STRETCH_AT {
        let k = from_floor / STRETCH_AT;
        (egui::lerp(1.25..=0.9, k), egui::lerp(0.75..=1.12, k))
    } else {
        let k = (from_floor - STRETCH_AT) / (0.5 - STRETCH_AT);
        (egui::lerp(0.9..=1.0, k), egui::lerp(1.12..=1.0, k))
    };
    let size = rest.size() * vec2(wide, tall);
    let center = rest.center_bottom() - vec2(0.0, HOP * up + size.y / 2.0);
    (Rect::from_center_size(center, size), up)
}

/// A shadow on the floor under a hopping icon, smaller and fainter the higher it is.
fn paint_shadow(ui: &egui::Ui, rest: Rect, up: f32) {
    let radius = vec2(rest.width() * 0.4 * (1.0 - 0.6 * up), 1.5);
    let color = theme::text().gamma_multiply(0.3 - 0.18 * up);
    let center = rest.center_bottom() + vec2(0.0, radius.y);
    ui.painter()
        .add(egui::Shape::ellipse_filled(center, radius, color));
}

/// Line `i`, `height` tall; when to redraw it, `None` while off screen.
fn row(ui: &mut egui::Ui, line: &Line, i: usize, now: f64, height: f32) -> Option<Duration> {
    let doing = held(ui, line, now);
    let top = ui.cursor().min;
    let area = Rect::from_min_size(top, vec2(ui.available_width(), height));
    if !ui.is_rect_visible(area) {
        ui.allocate_space(vec2(AVATAR, height));
        return None;
    }
    let waiting = doing == Doing::Waiting;
    ui.horizontal(|ui| {
        ui.set_height(height);
        let (icon, _) = ui.allocate_exact_size(vec2(AVATAR, AVATAR), Sense::hover());
        // Only the picture moves: the layout around it stays put.
        let picture = if waiting {
            icon
        } else {
            let (picture, up) = hop(icon, now, i);
            paint_shadow(ui, icon, up);
            picture
        };
        paint_icon(ui, line.provider, picture);
        if let Some(handle) = &line.handle {
            ui.label(RichText::new(handle).strong().color(theme::text()));
        }
        if let Some(role) = &line.role {
            egui::Frame::new()
                .stroke(Stroke::new(1.0, theme::border()))
                .corner_radius(CornerRadius::same(theme::CHIP_RADIUS))
                .inner_margin(egui::Margin::symmetric(5, 0))
                .show(ui, |ui| {
                    ui.label(RichText::new(role).small().color(theme::text_muted()));
                });
        }
        let time = line.started.map(|started| {
            let text = RichText::new(elapsed(started.elapsed().as_secs()));
            egui::WidgetText::from(text.small().color(theme::text_muted())).into_galley(
                ui,
                Some(egui::TextWrapMode::Extend),
                f32::INFINITY,
                egui::TextStyle::Small,
            )
        });
        // The label gives way first, so the time stays on a narrow pane.
        let taken = time
            .as_ref()
            .map_or(0.0, |g| g.size().x + ui.spacing().item_spacing.x);
        let width = (ui.available_width() - taken).max(0.0);
        ui.scope(|ui| {
            ui.set_max_width(width);
            let label = if waiting {
                egui::Label::new(RichText::new(doing.text()).color(theme::text_muted()))
            } else {
                egui::Label::new(shimmer(ui, &doing.text(), now))
            };
            ui.add(label.truncate());
        });
        if let Some(time) = time {
            ui.label(time);
        }
    });
    Some(if waiting { CLOCK } else { FRAME })
}

fn paint_icon(ui: &egui::Ui, provider: ProviderId, rect: Rect) {
    if let Some(tex) = conversation::cli_symbol(ui.ctx(), provider) {
        egui::Image::new(&tex).paint_at(ui, rect);
    }
}

/// The activity to draw: a new one waits until the last has been up for `HOLD`, except a wait for
/// the user. A new turn starts afresh.
fn held(ui: &egui::Ui, line: &Line, now: f64) -> Doing {
    let id = Id::unique(("working_label", line.session));
    let last: Option<(Doing, f64, Option<Instant>)> = ui.data_mut(|d| d.get_temp(id));
    match last {
        Some((doing, since, turn))
            if turn == line.started
                && (doing == line.doing
                    || (line.doing != Doing::Waiting && now - since < HOLD)) =>
        {
            doing
        }
        _ => {
            ui.data_mut(|d| d.insert_temp(id, (line.doing.clone(), now, line.started)));
            line.doing.clone()
        }
    }
}

/// `text` muted, with a highlight that sweeps across it. Its place follows the clock alone, so it
/// keeps moving smoothly when the words change.
fn shimmer(ui: &egui::Ui, text: &str, now: f64) -> LayoutJob {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let (base, bright) = (theme::text_muted(), theme::text());
    let travel = text.chars().count() as f32 + 2.0 * BAND;
    let center = (now / SWEEP).fract() as f32 * travel - BAND;
    // Runs of one color are one section: only the highlight is laid out letter by letter.
    let mut runs: Vec<(String, Color32)> = Vec::new();
    for (i, c) in text.chars().enumerate() {
        let glow = (1.0 - (i as f32 - center).abs() / BAND).max(0.0);
        let color = base.lerp_to_gamma(bright, glow);
        match runs.last_mut() {
            Some((run, last)) if *last == color => run.push(c),
            _ => runs.push((c.to_string(), color)),
        }
    }
    let mut job = LayoutJob::default();
    for (run, color) in runs {
        job.append(&run, 0.0, TextFormat::simple(font.clone(), color));
    }
    job
}

fn elapsed(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m {:02}s", secs / 60, secs % 60),
        _ => format!("{}h {:02}m", secs / 3600, secs / 60 % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn working(live: &str) -> SessionVm {
        let mut vm = crate::chat::composer::test_support::vm(String::new());
        vm.status = SessionStatus::Streaming;
        vm.live_text = live.into();
        vm
    }

    fn doing(vm: &SessionVm) -> Option<Doing> {
        Line::of(vm).map(|l| l.doing)
    }

    #[test]
    fn a_running_turn_keeps_its_line_whatever_it_is_doing() {
        let mut vm = working("");
        assert_eq!(doing(&vm), Some(Doing::Working));
        vm.thinking_tokens = Some(200);
        assert_eq!(doing(&vm), Some(Doing::Thinking));
        vm.activity
            .tool_started("t1", "Read", r#"{"file_path":"/a/b/feed.rs"}"#);
        assert_eq!(doing(&vm), Some(Doing::Tool("Read feed.rs".into())));
        vm.activity.tool_ended("t1");
        vm.live_text = "Hi".into();
        assert!(Line::of(&vm).is_some_and(|l| l.writing));
        vm.status = SessionStatus::NeedsApproval;
        assert_eq!(doing(&vm), Some(Doing::Waiting));
        vm.status = SessionStatus::Idle;
        assert_eq!(doing(&vm), None);
        vm.status_text = Some("Loading".into());
        assert_eq!(doing(&vm), Some(Doing::Said("Loading".into())));
    }

    #[test]
    fn a_hop_squashes_on_the_floor_stretches_off_it_and_the_next_line_trails() {
        let rest = Rect::from_min_size(egui::pos2(0.0, 100.0), vec2(AVATAR, AVATAR));
        for step in 0..100 {
            let (icon, _) = hop(rest, f64::from(step) * 0.037, 1);
            assert!(icon.bottom() <= rest.bottom() + 1e-3, "{icon:?}");
            assert!(icon.bottom() >= rest.bottom() - HOP - 1e-3, "{icon:?}");
            assert_eq!(icon.center().x, rest.center().x);
        }
        let (landed, up) = hop(rest, 0.0, 0);
        assert!(up == 0.0 && landed.width() > landed.height());
        let (leaving, _) = hop(rest, PERIOD * f64::from(STRETCH_AT), 0);
        assert!(leaving.height() > leaving.width());
        let (top, up) = hop(rest, PERIOD / 2.0, 0);
        assert!((up - 1.0).abs() < 1e-3 && (top.size() - rest.size()).length() < 1e-3);
        assert!(hop(rest, PERIOD / 2.0, 1).1 < 1.0);
    }

    #[test]
    fn a_tool_is_named_by_its_command_or_file() {
        let label = |name, input| tool_label(name, input);
        assert_eq!(
            label("Bash", r#"{"command":"cargo test\n-q"}"#),
            "cargo test"
        );
        assert_eq!(label("mcp__x__deploy", r#"{"env":"a"}"#), "deploy");
        assert_eq!(label("Edit", "not json"), "Edit");
        assert_eq!(label("Bash", r#"{"command":"\n  ls"}"#), "ls");
    }

    /// Runs one frame at `time` and returns what it painted and how tall it was.
    fn frame(ctx: &egui::Context, time: f64, lines: Vec<Line>, linger: bool) -> (String, f32) {
        let input = egui::RawInput {
            time: Some(time),
            ..Default::default()
        };
        let mut height = 0.0;
        let full = ctx.run_ui(input, |ui| {
            let top = ui.cursor().top();
            show(ui, "chat", lines.clone(), linger);
            height = ui.cursor().top() - top;
        });
        let mut text = String::new();
        for clipped in &full.shapes {
            if let egui::Shape::Text(t) = &clipped.shape {
                text.push_str(t.galley.text());
                text.push('\n');
            }
        }
        full.drop_without_applying_deltas();
        (text, height)
    }

    #[test]
    fn a_hand_off_and_a_finished_teammate_leave_the_height_alone() {
        let ctx = egui::Context::default();
        let line = |handle: &str| {
            Line::of(&working(""))
                .map(|l| l.member(handle, None))
                .expect("a running turn")
        };
        let (_, two) = frame(&ctx, 1.0, vec![line("a"), line("b")], true);
        let (text, one) = frame(&ctx, 1.5, vec![line("b")], true);
        assert_eq!(one, two);
        assert!(!text.contains("a\n"), "{text}");
        let (text, gap) = frame(&ctx, 2.0, Vec::new(), true);
        assert_eq!(gap, two);
        assert!(text.contains("b\n"), "{text}");
        let (_, idle) = frame(&ctx, 2.9, Vec::new(), true);
        assert_eq!(idle, two);
        assert_eq!(frame(&ctx, 3.1, Vec::new(), true).1, 0.0);
    }

    #[test]
    fn rows_keep_one_height_in_a_large_font_and_off_screen() {
        let line = || Line::of(&working("")).expect("a running turn");
        let tall = |lines: Vec<Line>, clip: bool| {
            let ctx = egui::Context::default();
            ctx.all_styles_mut(|s| {
                s.text_styles
                    .insert(egui::TextStyle::Body, egui::FontId::proportional(32.0));
            });
            let mut height = 0.0;
            for _ in 0..2 {
                ctx.run_ui(egui::RawInput::default(), |ui| {
                    if clip {
                        ui.set_clip_rect(Rect::NOTHING);
                    }
                    let top = ui.cursor().top();
                    show(ui, "chat", lines.clone(), false);
                    height = ui.cursor().top() - top;
                })
                .drop_without_applying_deltas();
            }
            height
        };
        let drawn = tall(vec![line(), line()], false);
        assert_eq!(drawn, tall(vec![line(), line()], true));
        assert!(drawn > 2.0 * 32.0, "{drawn}");
    }

    #[test]
    fn a_long_command_leaves_room_for_the_time() {
        let mut vm = working("");
        vm.activity = Activity::turn_started();
        let command = format!(r#"{{"command":"{}"}}"#, "x".repeat(200));
        vm.activity.tool_started("t", "Bash", &command);
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(220.0, 100.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let full = ctx.run_ui(input, |ui| {
            show(ui, "chat", Line::of(&vm).into_iter().collect(), false);
        });
        let time = full.shapes.iter().find_map(|c| match &c.shape {
            egui::Shape::Text(t) if t.galley.text() == "0s" => {
                Some(t.galley.rect.translate(t.pos.to_vec2()))
            }
            _ => None,
        });
        full.drop_without_applying_deltas();
        assert!(
            time.is_some_and(|r| r.right() <= screen.right()),
            "{time:?}"
        );
    }

    #[test]
    fn a_label_is_held_before_the_next_one_replaces_it() {
        let ctx = egui::Context::default();
        let mut vm = working("");
        let at =
            |vm: &SessionVm, time| frame(&ctx, time, Line::of(vm).into_iter().collect(), false).0;
        vm.thinking_tokens = Some(1);
        let thinking = Doing::Thinking.text();
        assert!(at(&vm, 1.0).contains(&thinking));
        vm.activity.tool_started("t", "Bash", r#"{"command":"ls"}"#);
        assert!(at(&vm, 1.5).contains(&thinking));
        assert!(at(&vm, 2.1).contains("ls"));
    }

    #[test]
    fn a_line_is_undrawn_but_keeps_its_space_until_the_text_is_quiet() {
        let ctx = egui::Context::default();
        let mut vm = working("");
        let at =
            |vm: &SessionVm, time| frame(&ctx, time, Line::of(vm).into_iter().collect(), false);
        let busy = Doing::Working.text();
        let (text, tall) = at(&vm, 1.0);
        assert!(text.contains(&busy), "{text}");
        vm.live_text = "Hi".into();
        assert_eq!(at(&vm, 1.1), (String::new(), tall));
        vm.live_text.clear();
        assert_eq!(at(&vm, 1.9), (String::new(), tall));
        let (text, _) = at(&vm, 2.2);
        assert!(text.contains(&busy), "{text}");
    }

    #[test]
    fn a_turn_that_ends_writing_leaves_no_line_behind_and_the_next_one_shows_at_once() {
        let ctx = egui::Context::default();
        let mut vm = working("Hi");
        vm.activity = Activity::turn_started();
        let one = |vm: &SessionVm| Line::of(vm).into_iter().collect::<Vec<_>>();
        let (_, tall) = frame(&ctx, 1.0, one(&vm), true);
        vm.live_text.clear();
        for time in [1.2, 1.9, 2.15] {
            let (text, height) = frame(&ctx, time, Vec::new(), true);
            assert_eq!((text.as_str(), height), ("", tall), "at {time}");
        }
        assert_eq!(frame(&ctx, 2.25, Vec::new(), true).1, 0.0);

        let mut next = working("");
        next.session.id = vm.session.id;
        vm.live_text = "Hi".into();
        frame(&ctx, 3.0, one(&vm), false);
        next.activity = Activity::turn_started();
        let (text, _) = frame(&ctx, 3.1, one(&next), false);
        assert!(text.contains(&Doing::Working.text()), "{text}");
    }

    #[test]
    fn frames_are_asked_for_only_while_an_agent_works() {
        let delay = |lines: Vec<Line>| {
            let ctx = egui::Context::default();
            let mut out = None;
            // The first passes may repaint for their own setup; the last one settles.
            for _ in 0..3 {
                let full = ctx.run_ui(egui::RawInput::default(), |ui| {
                    show(ui, "chat", lines.clone(), false);
                });
                out = full
                    .viewport_output
                    .get(&egui::ViewportId::ROOT)
                    .map(|v| v.repaint_delay);
                full.drop_without_applying_deltas();
            }
            out
        };
        let line = Line::of(&working("")).expect("a running turn");
        assert!(delay(vec![line.clone()]).is_some_and(|d| d <= FRAME));
        // Waiting for the user, nothing moves but the clock.
        let mut vm = working("");
        vm.status = SessionStatus::NeedsApproval;
        let waiting = Line::of(&vm).expect("a waiting turn");
        assert!(delay(vec![waiting]).is_some_and(|d| d > FRAME && d <= CLOCK));
        assert!(delay(Vec::new()).is_some_and(|d| d > FRAME));
    }
}
