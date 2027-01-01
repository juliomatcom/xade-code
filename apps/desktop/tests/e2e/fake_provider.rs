//! The model, mocked: a provider that answers every prompt with `Echo: <prompt>` and keeps a
//! canned history. Everything above `AgentProvider` (session manager, store, UI) is the real
//! thing.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use time::OffsetDateTime;
use tokio::sync::{mpsc, Notify};
use xade_core::{
    AgentProvider, Effort, ImportedMessage, ImportedSession, ModelOption, ProviderError,
    ProviderEvent, ProviderId, QuotaKind, QuotaWindow, Role, SessionCommand, SessionHandle,
    SpawnConfig, TaskEnd, TextWeights, TokenCounting, UsageTotals,
};

/// The note in front of a new conversation's first prompt, as shipped.
const RICH_OUTPUT: &str = include_str!("../../../../assets/prompts/rich-output.md");

/// How the memory note, on by default, ends.
const END_OF_MEMORY: &str = "[End Xade Memory]";

/// A prompt with this also reports how much of the plan is used.
pub const QUOTA_PROMPT: &str = "REPORT_QUOTA";

/// A prompt with this is answered by saving a workspace memory.
pub const REMEMBER_PROMPT: &str = "REMEMBER_TABS";
/// A prompt with this is answered by suggesting a global memory.
pub const SUGGEST_PROMPT: &str = "SUGGEST_LINT";

/// A review prompt (the start of what a diff review asks) is answered with `REVIEW_REPLY`.
pub const REVIEW_PROMPT: &str = "You are reviewing uncommitted code changes";
pub const REVIEW_REPLY: &str =
    "Found a bug in the greeting.\n\n<suggested_prompt>Fix the greeting.</suggested_prompt>";
/// A prompt that carries the review given to the session's own model is answered with this.
pub const REVIEW_SEEN: &str = "Saw the review.";

/// The Changes Review's triage prompt and its file review prompt (phrases of the task they state)
/// are answered from what the prompt lists: a triage rates every path it lists and adds the summary, a file review gives two findings on lines of the file's first hunk.
pub const PR_TRIAGE_PROMPT: &str = "review the whole change. Give each file";
pub const PR_FILE_PROMPT: &str = "review ONE file of this change in depth";
pub const PR_SUMMARY: &str = "Grows the auth module and adds its tests.";
pub const PR_WHY_HIGH: &str = "Sensitive logic changed without tests.";
pub const PR_FINDING_CRITICAL: &str = "Anyone can reach this.";
pub const PR_FINDING_MINOR: &str = "The name is misleading.";

/// The risk the fake gives a path: auth is always high, the rest by a hash of the name.
pub fn pr_risk(path: &str) -> &'static str {
    let h = path
        .bytes()
        .fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(u32::from(b)));
    match (path.contains("auth"), h % 7) {
        (true, _) | (_, 0 | 1) => "high",
        (_, 2 | 3) => "medium",
        _ => "low",
    }
}

fn pr_triage_reply(prompt: &str) -> String {
    let paths: Vec<&str> = prompt
        .split_once("exactly these paths:\n")
        .and_then(|(_, rest)| rest.split_once("\n\nDiffs (unified"))
        .map(|(list, _)| list.lines().collect())
        .unwrap_or_default();
    let mut out = String::new();
    for path in &paths {
        let risk = pr_risk(path);
        let why = match risk {
            "high" => PR_WHY_HIGH,
            "medium" => "Worth a second look.",
            _ => "Looks routine.",
        };
        out.push_str(&format!(
            "{{\"type\":\"file\",\"path\":\"{path}\",\"risk\":\"{risk}\",\"why\":\"{why}\",\"tests\":\"none\"}}\n"
        ));
    }
    if prompt.contains("exactly one summary") {
        let order: Vec<String> = paths.iter().take(3).map(|p| format!("\"{p}\"")).collect();
        out.push_str(&format!(
            "{{\"type\":\"summary\",\"summary\":\"{PR_SUMMARY}\",\"overall_risk\":\"high\",\"review_order\":[{}]}}\n",
            order.join(",")
        ));
    }
    out
}

/// The reply to a Changes Review file review: the path is the one the prompt lists under "The file
/// to review", the lines are in its first hunk (`@@ -a,b +c,d @@`).
fn pr_file_reply(prompt: &str) -> String {
    let (_, rest) = prompt
        .split_once("The file to review:\n")
        .unwrap_or_default();
    let path = rest
        .lines()
        .next()
        .and_then(|l| l.split(" | ").next())
        .unwrap_or_default();
    let (start, count) = rest
        .lines()
        .find(|l| l.starts_with("@@ "))
        .and_then(|l| l.split(" +").nth(1))
        .and_then(|r| r.split(' ').next())
        .map(|r| match r.split_once(',') {
            Some((a, b)) => (a.parse().unwrap_or(1), b.parse().unwrap_or(1)),
            None => (r.parse().unwrap_or(1), 1usize),
        })
        .unwrap_or((1, 1));
    let at = |n: usize| start + n.min(count.saturating_sub(1));
    format!(
        r#"{{"path":"{path}","risk":"high","why":"The check was dropped.","tests":"none","findings":[{{"line":{},"severity":"critical","text":"{PR_FINDING_CRITICAL}"}},{{"line":{},"severity":"medium","text":"Errors are swallowed here."}},{{"line":{},"severity":"minor","text":"{PR_FINDING_MINOR}"}}]}}"#,
        at(3),
        at(5),
        at(8)
    )
}

/// A prompt with `CALC[text]` makes the model write `text` to `calc.txt` and say so.
pub const CALC_PROMPT: &str = "CALC[";

/// A Builder prompt that writes a file into the folder it runs in (its worktree).
pub const WORKTREE_WRITE_PROMPT: &str = "WRITE_IN_WORKTREE";
/// The file the worktree Builder writes.
pub const WORKTREE_WRITE_FILE: &str = "builder.rs";
/// A Lead prompt answered by landing the first Builder's work.
pub const WORKTREE_LAND_PROMPT: &str = "LAND_BUILDER_WORK";

/// A prompt with this is answered with a `<broadcast>` to the second teammate only.
pub const DIRECT_PROMPT: &str = "TRIGGER_DIRECT";

/// A prompt with this gets a short canned reply with no broadcast tags.
pub const STICKY_PROMPT: &str = "STICKY_REPLY";

/// Requests that exercise Configure with AI; the reply is a JSON settings patch.
pub const CONFIG_MATRIX_PROMPT: &str = "use a matrix theme";
pub const CONFIG_MIXED_PROMPT: &str = "mix preview and save changes";
pub const CONFIG_LONG_ERROR_PROMPT: &str = "make an unreadable theme";
pub const CONFIG_BACKGROUND_PROMPT: &str = "draw a background";
pub const CONFIG_EFFECT_PROMPT: &str = "make honey drip from the tab";
pub const CONFIG_HOLD_PROMPT: &str = "preview a slow change";

fn ai_settings_reply(prompt: &str) -> String {
    let block = if prompt.contains("theme_light (light)") {
        "theme_light"
    } else {
        "theme"
    };
    if prompt.contains(CONFIG_LONG_ERROR_PROMPT) {
        return format!(
            r##"{{"changes":{{"{block}":{{"text":"#000000","bg_app":"#000000","bg_sidebar":"#000000","bg_panel":"#000000","bg_window":"#000000","bg_file":"#000000","bg_raised":"#000000","bg_button":"#000000","accent":"#ffffff","accent_fill":"#ffffff","danger":"#ffffff","on_accent":"#ffffff"}}}},"note":"Make it black."}}"##
        );
    }
    if prompt.contains(CONFIG_BACKGROUND_PROMPT) {
        return format!(
            r##"{{"changes":{{"{block}":{{"background_image":"<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 1600 1000'><defs><radialGradient id='g'><stop offset='0' stop-color='#ffd9a0'/><stop offset='1' stop-color='#803060'/></radialGradient></defs><rect width='1600' height='1000' fill='#803060'/><circle cx='1000' cy='350' r='420' fill='url(#g)'/></svg>"}}}},"note":"Drew a sunset."}}"##
        );
    }
    if prompt.contains(CONFIG_EFFECT_PROMPT) {
        // The first try has a mistake, which the app sends back.
        let body = if prompt.contains("Your previous reply was rejected") {
            "let box = find_surface(MESSAGE_BOX, false); return vec4f(fx.accent.rgb, run_off(p, box, box.min.x + 60.0, fx.time, 3.0, 1.0));"
        } else {
            "return honey(p);"
        };
        return format!(
            r##"{{"changes":{{"{block}":{{"effect":"// @needs message_box\n// @every 8 3\nfn effect(p: vec2f) -> vec4f {{ {body} }}"}}}},"note":"Honey drips now."}}"##
        );
    }
    if prompt.contains(CONFIG_MIXED_PROMPT) {
        return r#"{"changes":{"font_size":15,"show_fps":true,"restore_windows":false},"note":"Larger text and the frame rate preview live; window restore applies on Save.","feature_request":{"title":"Add custom syntax highlighting","body":"Let users choose syntax highlighting colors per theme."}}"#.to_string();
    }
    if prompt.contains(CONFIG_MATRIX_PROMPT) {
        return format!(
            r##"{{"changes":{{"{block}":{{"bg_app":"#000000","bg_sidebar":"#000000","bg_status":"#000000","bg_panel":"#000000","bg_window":"#000000","bg_selected":"#003b22","bg_row_selected":"#00ff4024","bg_file":"#000000","bg_raised":"#000000","bg_hover":"#0a1f12","bg_button":"#000000","bg_active":"#00ff4422","bg_code_inline":"#00ff3d15","bg_terminal":"#000000","border":"#1a4d2e","border_strong":"#33cc88","border_light":"#33cc88","text":"#00ff66","text_muted":"#33cc88","text_ignored":"#1f7a4d","accent":"#006633","accent_fill":"#004d26","accent_hover":"#008a44","on_accent":"#ffffff","ok":"#33ff88","warn":"#c3ff00","danger":"#7a1f00","diff_add_bg":"#0a3d1c","diff_del_bg":"#3d0a0a","whitespace":"#0f4d2a","current_line":"#00ff3b0d"}}}},"note":"Applied a green-on-black Matrix theme."}}"##
        );
    }
    r#"{"changes":{"font_size":16},"note":"Made the text larger."}"#.to_string()
}

/// A prompt with this broadcasts mid-turn, then edits and commits `committed.txt` after the gate.
pub const TURN_DIGEST_PROMPT: &str = "COMMIT_AND_BROADCAST";
pub const TURN_DIGEST_BROADCAST: &str = "mid-turn broadcast";

/// A prompt with this asks for permission to run a command and answers with the verdict.
pub const ASK_PERMISSION_PROMPT: &str = "ASK_PERMISSION";

/// A prompt with this asks the user `QUESTION_INPUT` through the question tool, as the Claude CLI
/// does (the call, then the request), and answers with what came back: `answered: <question>=
/// <answer>` per answer, or `no answer`.
pub const ASK_QUESTION_PROMPT: &str = "ASK_A_QUESTION";
pub const QUESTION_INPUT: &str = r#"{"questions":[{"question":"Which color?","header":"Color","multiSelect":false,"options":[{"label":"Red","description":"A warm red."},{"label":"Blue","description":"A cool blue."}]}]}"#;

/// A prompt with this keeps the turn open until it is interrupted.
pub const HOLD_PROMPT: &str = "HOLD_TURN";

/// A prompt with this launches a background agent that outlives the turn, as the Claude CLI
/// does: `BackgroundAgents { running: 1 }`, the reply, `TurnComplete`; at the gate the agent ends
/// (`running: 0`) and the CLI reports it in a turn of its own, answered with `BACKGROUND_DONE`.
pub const BACKGROUND_PROMPT: &str = "LAUNCH_BACKGROUND_AGENT";
pub const BACKGROUND_LAUNCHED: &str = "Agent launched.";
pub const BACKGROUND_DONE: &str = "The background agent finished.";

/// A prompt with this edits `lib.rs`, starts `cargo test` and `cargo build` in the background and
/// ends the turn; at the gate the build fails, then the tests pass.
pub const BACKGROUND_CHECKS_PROMPT: &str = "RUN_BACKGROUND_CHECKS";
/// Like `BACKGROUND_CHECKS_PROMPT`, but after `TaskEnded` Claude wakes up with a gated Bash call
/// and edits a second file before finishing.
pub const FOLLOW_UP_BASH_CHECKS_PROMPT: &str = "RUN_BACKGROUND_CHECKS_THEN_BASH";
/// Like `BACKGROUND_CHECKS_PROMPT`, but at the gate the process exits with both still running.
pub const DROPPED_CHECKS_PROMPT: &str = "DROP_BACKGROUND_CHECKS";
pub const CHECKS_STARTED: &str = "Checks started.";
/// The reply the model writes on its own once the background checks have ended.
pub const CHECKS_FOLLOW_UP: &str = "Both checks have finished.";
/// The text the model streams before its autonomous follow-up Bash call.
pub const FOLLOW_UP_STREAMING: &str = "Inspecting the background results...";
/// The reply the model writes after its autonomous follow-up Bash and edit finish.
pub const FOLLOW_UP_BASH_REPLY: &str = "Follow-up edit done.";

/// A prompt with this makes the model edit `a.txt` (a real write plus an `Edit` call).
pub const EDIT_PROMPT: &str = "EDIT_A_FILE";
/// A prompt with this makes the model edit `script.sh` through a shell tool call.
pub const SHELL_PROMPT: &str = "SHELL_WRITE";

/// A prompt with this edits `README.md` through Bash and reports no checks, so Xade must
/// auto-check the Markdown file itself.
pub const AUTO_CHECK_DOC_PROMPT: &str = "AUTO_CHECK_DOC";
/// The reply `AUTO_CHECK_DOC_PROMPT` ends with.
pub const AUTO_CHECK_DOC_REPLIED: &str = "Updated the readme.";

/// A prompt with this edits `note.md` and runs the built-in `xade_check` MCP tool on it,
/// reporting its pass.
pub const XADE_CHECK_PROMPT: &str = "RUN_XADE_CHECK";
/// The reply `XADE_CHECK_PROMPT` ends with.
pub const XADE_CHECK_REPLIED: &str = "Checked the Markdown file.";
/// A prompt with this edits `report.md` and reports a check for it without making any call.
pub const REPORTED_CHECK_PROMPT: &str = "REPORT_XADE_CHECK";
/// The reply `REPORTED_CHECK_PROMPT` ends with.
pub const REPORTED_CHECK_REPLIED: &str = "Reported a check without calling it.";
/// Edits `main.rs`, passes `cargo check`, and fails the local `./check.sh`.
pub const MIXED_CHECKS_PROMPT: &str = "RUN_MIXED_CHECKS";
/// The reply `MIXED_CHECKS_PROMPT` ends with.
pub const MIXED_CHECKS_REPLIED: &str = "Ran the checks; lint failed.";

/// A prompt with this is answered by streaming `RICH_CHUNKS`, waiting at the gate after each.
pub const RICH_PROMPT: &str = "DRAW_RICH";
/// A prompt with this streams pieces over about 1.6 s before its final reply, so the live token
/// rate meter shows and is then cleared by the turn end.
pub const RATE_PROMPT: &str = "STREAM_RATE";
pub const RATE_REPLY: &str = "Streamed rate reply.";
pub const RICH_CHUNKS: [&str; 3] = [
    "Here:\n\n```svg\n<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 400 40\">\n",
    "<rect width=\"400\" height=\"40\"/>\n</svg>\n```\n\n```canvas Demo App\n<p>hi",
    "</p>\n```\n\n![chart](chart.png)\n\n```html\n<b>plain</b>\n```\n",
];

/// A prompt with this is answered by streaming a valid shader view with a slider.
pub const SHADER_PROMPT: &str = "DRAW_SHADER_VIEW";
/// The valid shader `SHADER_PROMPT` replies with.
pub const SHADER_SOURCE: &str = "// @slider gain 0.0 1.0 0.5\nfn image(pixel: vec2f) -> vec4f {\n    return vec4f(pixel / u.size, params.gain, 1.0);\n}";
/// A prompt with this is answered by a shader that fails validation with `missing_symbol`.
pub const BROKEN_SHADER_PROMPT: &str = "DRAW_BROKEN_SHADER";
/// The broken shader `BROKEN_SHADER_PROMPT` replies with.
pub const BROKEN_SHADER_SOURCE: &str =
    "fn image(pixel: vec2f) -> vec4f {\n    return missing_symbol;\n}";

pub struct FakeProvider {
    id: ProviderId,
    name: &'static str,
    /// Its models, all without thinking levels but the last.
    models: [(&'static str, &'static str); 2],
    history: Vec<ImportedSession>,
    next_id: AtomicU64,
    /// Let one chunk of a rich turn through per `notify_one`.
    pub gate: Arc<Notify>,
    /// Every prompt received, in order.
    pub prompts: Arc<Mutex<Vec<String>>>,
    /// Whether it offers Computer Use.
    pub computer_use: bool,
    /// For each process started, whether it was given the `computer` tool.
    pub spawned_with_computer: Arc<Mutex<Vec<bool>>>,
    /// The model and thinking level each process was started with.
    pub spawned_with_model: Arc<Mutex<Vec<(String, Effort)>>>,
    /// Whether its CLI is missing, as on a computer that never had it.
    pub not_installed: bool,
}

impl FakeProvider {
    /// `history`: the sessions this provider "already has", as (title, messages), all in `cwd`.
    pub fn new(cwd: &Path, history: &[(&str, &[(Role, &str)])]) -> Self {
        let now = OffsetDateTime::now_utc();
        let history = history
            .iter()
            .enumerate()
            .map(|(i, (title, messages))| ImportedSession {
                provider_session_id: format!("past-session-{i}"),
                cwd: cwd.into(),
                title: (*title).into(),
                model_id: "fake-model".into(),
                created_at: now,
                updated_at: now,
                usage: UsageTotals::default(),
                messages: messages
                    .iter()
                    .map(|(role, text)| ImportedMessage {
                        role: *role,
                        content_text: (*text).into(),
                        tool_name: None,
                        tool_use_id: None,
                        tool_payload_json: None,
                        is_error: false,
                        created_at: now,
                    })
                    .collect(),
            })
            .collect();
        FakeProvider {
            id: ProviderId::Claude,
            name: "Fake",
            models: [
                ("fake-model", "Fake model"),
                ("fake-thinker", "Fake thinker"),
            ],
            history,
            next_id: AtomicU64::new(1),
            gate: Arc::default(),
            prompts: Arc::default(),
            computer_use: false,
            spawned_with_computer: Arc::default(),
            spawned_with_model: Arc::default(),
            not_installed: false,
        }
    }

    /// A second provider to have beside the first, with nothing to import.
    pub fn codex(cwd: &Path) -> Self {
        Self::codex_with(cwd, &[])
    }

    /// Like `codex`, already having `history`.
    pub fn codex_with(cwd: &Path, history: &[(&str, &[(Role, &str)])]) -> Self {
        let mut own = Self::new(cwd, history);
        for past in &mut own.history {
            past.model_id = "codex-model".into();
        }
        FakeProvider {
            id: ProviderId::Codex,
            name: "Fake Codex",
            models: [
                ("codex-model", "Codex model"),
                ("codex-thinker", "Codex thinker"),
            ],
            // Each provider's own ids.
            next_id: AtomicU64::new(1_000),
            ..own
        }
    }
}

impl AgentProvider for FakeProvider {
    fn id(&self) -> ProviderId {
        self.id
    }
    fn display_name(&self) -> &'static str {
        self.name
    }
    fn models(&self) -> Vec<ModelOption> {
        let [plain, thinker] = self.models;
        vec![
            ModelOption {
                id: plain.0.into(),
                label: plain.1.into(),
                description: "Scripted".into(),
                effort_levels: Vec::new(),
            },
            ModelOption {
                id: thinker.0.into(),
                label: thinker.1.into(),
                description: "Scripted, with thinking levels".into(),
                effort_levels: vec![
                    Effort::Low,
                    Effort::Medium,
                    Effort::High,
                    Effort::XHigh,
                    Effort::Max,
                ],
            },
        ]
    }
    fn default_model(&self) -> String {
        self.models[0].0.into()
    }
    fn effort_levels(&self) -> Vec<Effort> {
        vec![Effort::Default]
    }
    fn token_counting(&self, _model_id: &str) -> Option<TokenCounting> {
        Some(TokenCounting::ByText(TextWeights::CLAUDE))
    }
    fn supports_computer_use(&self) -> bool {
        self.computer_use
    }
    fn preflight(&self) -> Result<(), ProviderError> {
        if self.not_installed {
            return Err(ProviderError::NotInstalled);
        }
        Ok(())
    }
    fn import_sessions(&self) -> Vec<ImportedSession> {
        self.history.clone()
    }
    fn spawn(&self, cfg: SpawnConfig) -> Result<SessionHandle, ProviderError> {
        self.spawned_with_computer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(cfg.computer_use.is_some());
        self.spawned_with_model
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((cfg.model_id.clone(), cfg.effort));
        let psid = cfg.resume.clone().unwrap_or_else(|| {
            let n = self.next_id.fetch_add(1, Ordering::Relaxed);
            format!("fake-session-{n}")
        });
        let model_id = cfg.model_id.clone();
        let cwd = cfg.cwd.clone();
        let gate = self.gate.clone();
        let prompts = self.prompts.clone();
        let (commands, mut cmd_rx) = mpsc::unbounded_channel();
        let (ev_tx, events) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(cmd) = cmd_rx.recv().await {
                match cmd {
                    SessionCommand::SendPrompt(text) => {
                        prompts
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push(text.clone());
                        let _ = ev_tx.send(ProviderEvent::Started {
                            provider_session_id: psid.clone(),
                            model_id: model_id.clone(),
                        });
                        if text.contains(QUOTA_PROMPT) {
                            let _ = ev_tx.send(ProviderEvent::Quota(QuotaWindow {
                                kind: QuotaKind::FiveHour,
                                utilization_pct: 40.0,
                                resets_at: None,
                            }));
                        }
                        if text.contains(CONFIG_HOLD_PROMPT) {
                            gate.notified().await;
                        }
                        if text.contains(EDIT_PROMPT) {
                            let path = cwd.join("a.txt");
                            let _ = std::fs::write(&path, "one\nchanged\n");
                            let _ = ev_tx.send(ProviderEvent::ToolUse {
                                tool_use_id: "edit-1".into(),
                                name: "Edit".into(),
                                input_json: serde_json::json!({
                                    "file_path": path,
                                    "old_string": "one\n",
                                    "new_string": "one\nchanged\n",
                                })
                                .to_string(),
                            });
                            let _ = ev_tx.send(ProviderEvent::ToolResult {
                                tool_use_id: "edit-1".into(),
                                output: "ok".into(),
                                is_error: false,
                                structured_json: None,
                            });
                        }
                        if text.contains(SHELL_PROMPT) {
                            let path = cwd.join("script.sh");
                            let _ = ev_tx.send(ProviderEvent::ToolUse {
                                tool_use_id: "shell-1".into(),
                                name: "Bash".into(),
                                input_json: serde_json::json!({
                                    "command": "printf 'script\\n' > script.sh",
                                })
                                .to_string(),
                            });
                            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
                            let _ = std::fs::write(&path, "script\n");
                            let _ = ev_tx.send(ProviderEvent::ToolResult {
                                tool_use_id: "shell-1".into(),
                                output: "".into(),
                                is_error: false,
                                structured_json: None,
                            });
                        }
                        if text.contains(AUTO_CHECK_DOC_PROMPT) {
                            let _ = ev_tx.send(ProviderEvent::ToolUse {
                                tool_use_id: "edit-auto".into(),
                                name: "Bash".into(),
                                input_json: serde_json::json!({
                                    "command": "printf '# Notes\\n' > README.md",
                                })
                                .to_string(),
                            });
                            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
                            let _ = std::fs::write(cwd.join("README.md"), "# Notes\n");
                            let _ = ev_tx.send(ProviderEvent::ToolResult {
                                tool_use_id: "edit-auto".into(),
                                output: "".into(),
                                is_error: false,
                                structured_json: None,
                            });
                            let _ = ev_tx.send(ProviderEvent::AssistantText {
                                text: AUTO_CHECK_DOC_REPLIED.into(),
                            });
                            let _ = ev_tx.send(ProviderEvent::TurnComplete {
                                usage: UsageTotals::default(),
                                is_error: false,
                                interrupted: false,
                            });
                            continue;
                        }
                        if text.contains(XADE_CHECK_PROMPT) {
                            let path = cwd.join("note.md");
                            let note = "#  Note\n\nSome    text\n";
                            let _ = std::fs::write(&path, note);
                            let _ = ev_tx.send(ProviderEvent::ToolUse {
                                tool_use_id: "edit-note".into(),
                                name: "Edit".into(),
                                input_json: serde_json::json!({
                                    "file_path": path,
                                    "old_string": "",
                                    "new_string": note,
                                })
                                .to_string(),
                            });
                            let _ = ev_tx.send(ProviderEvent::ToolResult {
                                tool_use_id: "edit-note".into(),
                                output: "ok".into(),
                                is_error: false,
                                structured_json: None,
                            });
                            let _ = ev_tx.send(ProviderEvent::ToolUse {
                                tool_use_id: "check-note".into(),
                                name: "mcp__xade_tools__xade_check".into(),
                                input_json: serde_json::json!({"paths": ["note.md"]}).to_string(),
                            });
                            let _ = ev_tx.send(ProviderEvent::ToolResult {
                                tool_use_id: "check-note".into(),
                                output: "Report as: xade check note.md\nxade-check: ok files=1\n"
                                    .into(),
                                is_error: false,
                                structured_json: None,
                            });
                            let _ = ev_tx.send(ProviderEvent::AssistantText {
                                text: format!(
                                    "{XADE_CHECK_REPLIED}\n\n```checks\npass | markdown | Markdown is valid | xade check note.md\n```"
                                ),
                            });
                            let _ = ev_tx.send(ProviderEvent::TurnComplete {
                                usage: UsageTotals::default(),
                                is_error: false,
                                interrupted: false,
                            });
                            continue;
                        }
                        if text.contains(MIXED_CHECKS_PROMPT) {
                            let path = cwd.join("main.rs");
                            let code = "fn main() {}\n";
                            let _ = std::fs::write(&path, code);
                            let _ = ev_tx.send(ProviderEvent::ToolUse {
                                tool_use_id: "edit-mixed".into(),
                                name: "Edit".into(),
                                input_json: serde_json::json!({
                                    "file_path": path,
                                    "old_string": "",
                                    "new_string": code,
                                })
                                .to_string(),
                            });
                            let _ = ev_tx.send(ProviderEvent::ToolResult {
                                tool_use_id: "edit-mixed".into(),
                                output: "ok".into(),
                                is_error: false,
                                structured_json: None,
                            });
                            let _ = ev_tx.send(ProviderEvent::ToolUse {
                                tool_use_id: "check-mixed-pass".into(),
                                name: "Bash".into(),
                                input_json: serde_json::json!({"command": "cargo check"})
                                    .to_string(),
                            });
                            let _ = ev_tx.send(ProviderEvent::ToolResult {
                                tool_use_id: "check-mixed-pass".into(),
                                output: "Finished dev profile".into(),
                                is_error: false,
                                structured_json: None,
                            });
                            let _ = ev_tx.send(ProviderEvent::ToolUse {
                                tool_use_id: "check-mixed-fail".into(),
                                name: "Bash".into(),
                                input_json: serde_json::json!({"command": "./check.sh"})
                                    .to_string(),
                            });
                            let _ = ev_tx.send(ProviderEvent::ToolResult {
                                tool_use_id: "check-mixed-fail".into(),
                                output: "missing marker".into(),
                                is_error: true,
                                structured_json: None,
                            });
                            let _ = ev_tx.send(ProviderEvent::AssistantText {
                                text: format!(
                                    "{MIXED_CHECKS_REPLIED}\n\n```checks\npass | build | Code compiles | cargo check\nfail | lint | Marker exists | ./check.sh\n```"
                                ),
                            });
                            let _ = ev_tx.send(ProviderEvent::TurnComplete {
                                usage: UsageTotals::default(),
                                is_error: false,
                                interrupted: false,
                            });
                            continue;
                        }
                        if text.contains(REPORTED_CHECK_PROMPT) {
                            let path = cwd.join("report.md");
                            let report = "#  Report\n";
                            let _ = std::fs::write(&path, report);
                            let _ = ev_tx.send(ProviderEvent::ToolUse {
                                tool_use_id: "edit-report".into(),
                                name: "Edit".into(),
                                input_json: serde_json::json!({
                                    "file_path": path,
                                    "old_string": "",
                                    "new_string": report,
                                })
                                .to_string(),
                            });
                            let _ = ev_tx.send(ProviderEvent::ToolResult {
                                tool_use_id: "edit-report".into(),
                                output: "ok".into(),
                                is_error: false,
                                structured_json: None,
                            });
                            let _ = ev_tx.send(ProviderEvent::AssistantText {
                                text: format!(
                                    "{REPORTED_CHECK_REPLIED}\n\n```checks\npass | markdown | Markdown is valid | xade check report.md\n```"
                                ),
                            });
                            let _ = ev_tx.send(ProviderEvent::TurnComplete {
                                usage: UsageTotals::default(),
                                is_error: false,
                                interrupted: false,
                            });
                            continue;
                        }
                        if text.contains(TURN_DIGEST_PROMPT) {
                            let _ = ev_tx.send(ProviderEvent::AssistantText {
                                text: format!("Working on it.\n<broadcast>{TURN_DIGEST_BROADCAST}</broadcast>"),
                            });
                            gate.notified().await;
                            let _ =
                                std::fs::write(cwd.join("committed.txt"), "committed in turn\n");
                            let git = |args: &[&str]| {
                                std::process::Command::new("git")
                                    .arg("-C")
                                    .arg(&cwd)
                                    .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                                    .args(["-c", "commit.gpgsign=false"])
                                    .args(args)
                                    .stdin(std::process::Stdio::null())
                                    .stdout(std::process::Stdio::null())
                                    .stderr(std::process::Stdio::null())
                                    .status()
                                    .is_ok_and(|s| s.success())
                            };
                            let _ = git(&["add", "committed.txt"]);
                            let _ = git(&["commit", "-qm", "turn work"]);
                            let _ = ev_tx.send(ProviderEvent::TurnComplete {
                                usage: UsageTotals::default(),
                                is_error: false,
                                interrupted: false,
                            });
                            continue;
                        }
                        if text.contains(HOLD_PROMPT) {
                            loop {
                                match cmd_rx.recv().await {
                                    Some(SessionCommand::Interrupt) => break,
                                    Some(SessionCommand::Shutdown) | None => return,
                                    Some(_) => {}
                                }
                            }
                            let _ = ev_tx.send(ProviderEvent::TurnComplete {
                                usage: UsageTotals::default(),
                                is_error: false,
                                interrupted: true,
                            });
                            continue;
                        }
                        if text.contains(RATE_PROMPT) {
                            for i in 0..9 {
                                if i > 0 {
                                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                                }
                                let _ = ev_tx.send(ProviderEvent::TextDelta(
                                    "Streaming rate piece. ".into(),
                                ));
                            }
                            let _ = ev_tx.send(ProviderEvent::AssistantText {
                                text: RATE_REPLY.into(),
                            });
                            let _ = ev_tx.send(ProviderEvent::TurnComplete {
                                usage: UsageTotals::default(),
                                is_error: false,
                                interrupted: false,
                            });
                            continue;
                        }
                        let dropped = text.contains(DROPPED_CHECKS_PROMPT);
                        let follow_up_bash = text.contains(FOLLOW_UP_BASH_CHECKS_PROMPT);
                        if dropped || follow_up_bash || text.contains(BACKGROUND_CHECKS_PROMPT) {
                            let path = cwd.join("lib.rs");
                            let _ = std::fs::write(&path, "fn main() {}\n");
                            let call = |id: &str, name: &str, input: serde_json::Value| {
                                let _ = ev_tx.send(ProviderEvent::ToolUse {
                                    tool_use_id: id.into(),
                                    name: name.into(),
                                    input_json: input.to_string(),
                                });
                            };
                            let result = |id: &str, structured_json: Option<String>| {
                                let _ = ev_tx.send(ProviderEvent::ToolResult {
                                    tool_use_id: id.into(),
                                    output: "ok".into(),
                                    is_error: false,
                                    structured_json,
                                });
                            };
                            call(
                                "edit-lib",
                                "Edit",
                                serde_json::json!({
                                    "file_path": path,
                                    "old_string": "",
                                    "new_string": "fn main() {}\n",
                                }),
                            );
                            result("edit-lib", None);
                            for (id, command) in [("test", "cargo test"), ("build", "cargo build")]
                            {
                                call(id, "Bash", serde_json::json!({ "command": command }));
                                let task = serde_json::json!({ "backgroundTaskId": id });
                                result(id, Some(task.to_string()));
                            }
                            let _ = ev_tx.send(ProviderEvent::AssistantText {
                                text: CHECKS_STARTED.into(),
                            });
                            let _ = ev_tx.send(ProviderEvent::TurnComplete {
                                usage: UsageTotals::default(),
                                is_error: false,
                                interrupted: false,
                            });
                            let (gate, ev_tx, cwd) = (gate.clone(), ev_tx.clone(), cwd.clone());
                            tokio::spawn(async move {
                                gate.notified().await;
                                if dropped {
                                    let _ = ev_tx.send(ProviderEvent::Exited { code: Some(1) });
                                    return;
                                }
                                for (id, end) in
                                    [("build", TaskEnd::Failed), ("test", TaskEnd::Completed)]
                                {
                                    let _ = ev_tx.send(ProviderEvent::TaskEnded {
                                        tool_use_id: id.into(),
                                        end,
                                    });
                                }
                                // As the CLI does: an empty turn, then one with its reply.
                                let turn = ProviderEvent::TurnComplete {
                                    usage: UsageTotals::default(),
                                    is_error: false,
                                    interrupted: false,
                                };
                                let _ = ev_tx.send(turn.clone());
                                if follow_up_bash {
                                    let _ = ev_tx
                                        .send(ProviderEvent::TextDelta(FOLLOW_UP_STREAMING.into()));
                                    gate.notified().await;
                                    let _ = ev_tx.send(ProviderEvent::ToolUse {
                                        tool_use_id: "follow-up-bash".into(),
                                        name: "Bash".into(),
                                        input_json: serde_json::json!({
                                            "command": "echo inspect-bg"
                                        })
                                        .to_string(),
                                    });
                                    gate.notified().await;
                                    let _ = ev_tx.send(ProviderEvent::ToolResult {
                                        tool_use_id: "follow-up-bash".into(),
                                        output: "inspect-bg\n".into(),
                                        is_error: false,
                                        structured_json: None,
                                    });
                                    let next_path = cwd.join("follow_up.rs");
                                    let _ = std::fs::write(&next_path, "pub fn next() {}\n");
                                    let _ = ev_tx.send(ProviderEvent::ToolUse {
                                        tool_use_id: "edit-next".into(),
                                        name: "Edit".into(),
                                        input_json: serde_json::json!({
                                            "file_path": next_path,
                                            "old_string": "",
                                            "new_string": "pub fn next() {}\n",
                                        })
                                        .to_string(),
                                    });
                                    let _ = ev_tx.send(ProviderEvent::ToolResult {
                                        tool_use_id: "edit-next".into(),
                                        output: "ok".into(),
                                        is_error: false,
                                        structured_json: None,
                                    });
                                    let _ = ev_tx.send(ProviderEvent::AssistantText {
                                        text: FOLLOW_UP_BASH_REPLY.into(),
                                    });
                                    let _ = ev_tx.send(turn);
                                    return;
                                }
                                let _ = ev_tx.send(ProviderEvent::AssistantText {
                                    text: CHECKS_FOLLOW_UP.into(),
                                });
                                let _ = ev_tx.send(turn);
                            });
                            continue;
                        }
                        if text.contains(BACKGROUND_PROMPT) {
                            let _ = ev_tx.send(ProviderEvent::BackgroundAgents { running: 1 });
                            let _ = ev_tx.send(ProviderEvent::AssistantText {
                                text: BACKGROUND_LAUNCHED.into(),
                            });
                            let _ = ev_tx.send(ProviderEvent::TurnComplete {
                                usage: UsageTotals::default(),
                                is_error: false,
                                interrupted: false,
                            });
                            let (gate, ev_tx) = (gate.clone(), ev_tx.clone());
                            tokio::spawn(async move {
                                gate.notified().await;
                                let _ = ev_tx.send(ProviderEvent::BackgroundAgents { running: 0 });
                                let _ = ev_tx.send(ProviderEvent::AssistantText {
                                    text: BACKGROUND_DONE.into(),
                                });
                                let _ = ev_tx.send(ProviderEvent::TurnComplete {
                                    usage: UsageTotals::default(),
                                    is_error: false,
                                    interrupted: false,
                                });
                            });
                            continue;
                        }
                        let mut verdict = None;
                        if text.contains(ASK_PERMISSION_PROMPT) {
                            let _ = ev_tx.send(ProviderEvent::PermissionRequest {
                                request_id: "perm-1".into(),
                                tool_use_id: "tool-1".into(),
                                tool_name: "Bash".into(),
                                input_json: serde_json::json!({"command": "ls"}).to_string(),
                            });
                            loop {
                                match cmd_rx.recv().await {
                                    Some(SessionCommand::RespondPermission { allow, .. }) => {
                                        verdict = Some(allow);
                                        break;
                                    }
                                    Some(SessionCommand::Shutdown) | None => return,
                                    Some(_) => {}
                                }
                            }
                        }
                        let mut answered = None;
                        if text.contains(ASK_QUESTION_PROMPT) {
                            let _ = ev_tx.send(ProviderEvent::ToolUse {
                                tool_use_id: "tool-q1".into(),
                                name: xade_core::question::TOOL.into(),
                                input_json: QUESTION_INPUT.into(),
                            });
                            let _ = ev_tx.send(ProviderEvent::PermissionRequest {
                                request_id: "perm-q1".into(),
                                tool_use_id: "tool-q1".into(),
                                tool_name: xade_core::question::TOOL.into(),
                                input_json: QUESTION_INPUT.into(),
                            });
                            let input = loop {
                                match cmd_rx.recv().await {
                                    Some(SessionCommand::RespondPermission {
                                        updated_input,
                                        ..
                                    }) => break updated_input,
                                    Some(SessionCommand::Shutdown) | None => return,
                                    Some(_) => {}
                                }
                            };
                            // The tool's result holds the input it ran with, answers included.
                            let result = input.unwrap_or_else(|| QUESTION_INPUT.into());
                            let answers: Vec<String> = xade_core::question::answers(&result)
                                .into_iter()
                                .map(|(question, answer)| format!("{question}={answer}"))
                                .collect();
                            let said = if answers.is_empty() {
                                "no answer".to_string()
                            } else {
                                format!("answered: {}", answers.join("; "))
                            };
                            let _ = ev_tx.send(ProviderEvent::ToolResult {
                                tool_use_id: "tool-q1".into(),
                                output: said.clone(),
                                is_error: false,
                                structured_json: Some(result),
                            });
                            answered = Some(said);
                        }
                        let calc = text.split_once(CALC_PROMPT).and_then(|(_, rest)| {
                            let (value, _) = rest.split_once(']')?;
                            let _ = std::fs::write(cwd.join("calc.txt"), format!("{value}\n"));
                            Some(value.to_string())
                        });
                        let worktree_write = text.contains(WORKTREE_WRITE_PROMPT);
                        if worktree_write {
                            let _ = std::fs::write(
                                cwd.join(WORKTREE_WRITE_FILE),
                                "pub fn from_builder() {}\n",
                            );
                        }
                        let reply = if text
                            .contains("You are the settings assistant inside Xade Code")
                        {
                            ai_settings_reply(&text)
                        } else if text.contains(STICKY_PROMPT) {
                            "Short reply.".to_string()
                        } else if text.contains(SHELL_PROMPT) {
                            "Script edited.".to_string()
                        } else if let Some(said) = answered {
                            said
                        } else if let Some(allow) = verdict {
                            format!("permission allowed: {allow}")
                        } else if let Some(value) = calc {
                            format!("calc written: {value}")
                        } else if text.contains(WORKTREE_LAND_PROMPT) {
                            "<land>@fake-model-2</land>".to_string()
                        } else if worktree_write {
                            "Wrote the file in my worktree.".to_string()
                        } else if text.contains(RICH_PROMPT) {
                            for chunk in RICH_CHUNKS {
                                let _ = ev_tx.send(ProviderEvent::TextDelta(chunk.into()));
                                gate.notified().await;
                            }
                            RICH_CHUNKS.concat()
                        } else if text.contains(BROKEN_SHADER_PROMPT) {
                            format!(
                                "Here is a broken shader.\n\n```shader Broken\n{BROKEN_SHADER_SOURCE}\n```\n"
                            )
                        } else if text.contains(SHADER_PROMPT) {
                            format!(
                                "Here is a live shader.\n\n```shader Glow\n{SHADER_SOURCE}\n```\n"
                            )
                        } else if text.contains(PR_TRIAGE_PROMPT) {
                            pr_triage_reply(&text)
                        } else if text.contains(PR_FILE_PROMPT) {
                            pr_file_reply(&text)
                        } else if text.contains(REVIEW_PROMPT) {
                            REVIEW_REPLY.to_string()
                        } else if text.contains("<guest_diff_review") {
                            REVIEW_SEEN.to_string()
                        } else if text.contains(REMEMBER_PROMPT) {
                            "<memory key=\"indent\" scope=\"workspace\" mode=\"save\">use tabs\
                             </memory>"
                                .to_string()
                        } else if text.contains(SUGGEST_PROMPT) {
                            "<memory key=\"lint\" scope=\"global\">run clippy</memory>".to_string()
                        } else if text.contains("Direct message from @") {
                            "Received direct message!".to_string()
                        } else if text.contains("[Team broadcast |") {
                            "Received team broadcast!".to_string()
                        } else if text.contains(DIRECT_PROMPT) {
                            "Private note to user.\n<broadcast to=\"@fake-model-2\">Direct plan for two</broadcast>"
                                .to_string()
                        } else if text.contains("TRIGGER_BROADCAST") {
                            "Private note to user.\n<broadcast>Plan ready from teammate</broadcast>"
                                .to_string()
                        } else if let Some(rest) = text.strip_prefix(RICH_OUTPUT.trim()) {
                            // The echo names the note instead of repeating it, and leaves out
                            // the memory note that follows.
                            let rest = rest.split_once(END_OF_MEMORY).map_or(rest, |(_, r)| r);
                            format!("Echo with rich output note: {}", rest.trim_start())
                        } else {
                            format!("Echo: {text}")
                        };
                        let _ = ev_tx.send(ProviderEvent::AssistantText { text: reply });
                        let _ = ev_tx.send(ProviderEvent::TurnComplete {
                            usage: UsageTotals::default(),
                            is_error: false,
                            interrupted: false,
                        });
                    }
                    SessionCommand::Shutdown => {
                        let _ = ev_tx.send(ProviderEvent::Exited { code: Some(0) });
                        return;
                    }
                    _ => {}
                }
            }
        });
        Ok(SessionHandle {
            commands,
            events,
            instructions_delivered: false,
        })
    }
}
