//! What happens on screen. A team of three CLIs adds rate limiting to a shop, on the left: the
//! lead plans and hands off, all three work at once, and a broadcast brings the work back
//! together. Before that a solo session answers with a water engine running in the chat, which
//! stays beside the team. All names and code are made up.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use egui::{Key, Modifiers, Pos2};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;
use time::OffsetDateTime;
use xade::i18n::EN;
use xade::icons;
use xade_core::{
    AgentProvider, Effort, ImportedMessage, ImportedSession, ProviderId, Role, SavedTeam,
    SavedTeamMember, TeamId, UsageTotals,
};
use xade_runtime::TeamStore;

use crate::provider::{DemoProvider, Stage, FLASH, NEON, OPUS, SOLO, SONNET};
use crate::stage::{Camera, FPS, SCALE, SIZE};
use crate::voice::Mic;

/// Frames OpenCode's test run takes.
const TESTS: u32 = 120;

/// The saved team the demo picks in the New Multi-Session dialog.
const TEAM_NAME: &str = "My blue team";

/// Saves the team before the app starts, so the dialog lists it like a team made last week.
fn saved_team(data: &Path) -> SavedTeam {
    let member = |provider_id, model: &str| SavedTeamMember {
        provider_id,
        model_id: model.into(),
        effort: Effort::High,
        name: String::new(),
        lead: false,
        role: String::new(),
    };
    let team = SavedTeam {
        id: TeamId::new(),
        name: TEAM_NAME.into(),
        members: vec![
            SavedTeamMember {
                lead: true,
                role: "Lead".into(),
                ..member(ProviderId::Antigravity, NEON)
            },
            member(ProviderId::Claude, OPUS),
            member(ProviderId::OpenCode, FLASH),
        ],
        style: None,
        builders_use_worktrees: false,
        bare_handles: false,
    };
    TeamStore::new(data)
        .save(&team)
        .expect("save the demo team")
}

const SOLO_PROMPT: &str =
    "Build a water engine for the summer sale banner: ripples that spread and follow the mouse.";
const FOLLOW_UP: &str = "Send Retry-After from the API too, then run the tests and commit.";
const TEAM_PROMPT: &str = "Add rate limiting to checkout. Plan it, then hand the rest to the team.";

/// Sessions already busy when the video starts, so the sidebar shows several at work: each
/// CLI's name in the top bar, its model, the prompt, what it says and the command it runs.
const BACKGROUND: [(&str, &str, &str, &str, &str, &str); 3] = [
    (
        "Codex",
        "gpt-5.5-codex",
        "GPT-5.5 Codex",
        "Upgrade the storefront to React 19",
        "Updating the packages first, then I'll fix what the type check finds.\n\n- `react` and `react-dom` to 19, with their types\n- Replace `forwardRef` in 11 form components\n- Move the cart to `useOptimistic`, so it updates before the server answers\n\nThen the storefront tests and a production build.",
        "npm install react@19 react-dom@19",
    ),
    (
        "Grok",
        "grok-4.7",
        "Grok 4.7",
        "Load test the orders API",
        "I'll ramp up to 500 requests a second and watch p99.\n\n- Warm up at 50 for a minute\n- Step to 200, then 500, holding two minutes each\n- Fail the run if p99 passes 300 ms or errors pass 0.1%\n\nThe slowest query so far is the order history join.",
        "k6 run load/orders.js",
    ),
    (
        "Copilot",
        "gpt-5.5",
        "GPT-5.5",
        "Add dark mode to the settings page",
        "Moving the hard-coded colors into CSS variables first.\n\n- 34 colors in `settings.css` become 9 tokens\n- A dark set under `prefers-color-scheme`\n- A toggle that remembers the choice\n\nContrast is checked on every pair before I wire the toggle.",
        "npm run dev",
    ),
];

const ERROR_RS: &str = r#"impl IntoResponse for CheckoutError {
    fn into_response(self) -> Response {
        match self {
            Self::RateLimited { retry_after } => (
                StatusCode::TOO_MANY_REQUESTS,
                [(RETRY_AFTER, retry_after.as_secs().to_string())],
            )
                .into_response(),
            other => (StatusCode::BAD_REQUEST, other.to_string()).into_response(),
        }
    }
}
"#;

/// The closing reply's live preview, laid out for the canvas's 800x500 page: the first payment
/// goes through, the second is rate limited.
const CHECKOUT_CANVAS: &str = include_str!("checkout.html");

const CHECKOUT_RS: &str = r#"pub async fn checkout(cart: Cart) -> Result<Order, CheckoutError> {
    let order = Order::from(cart);
    payments::charge(&order).await?;
    Ok(order)
}
"#;

const RATE_LIMIT_RS: &str = r#"use std::collections::HashMap;
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_secs(60);
const LIMIT: usize = 5;

#[derive(Default)]
pub struct RateLimiter {
    hits: HashMap<CustomerId, Vec<Instant>>,
}

impl RateLimiter {
    /// `Err` holds how long the customer has to wait.
    pub fn check(&mut self, id: CustomerId, now: Instant) -> Result<(), Duration> {
        let hits = self.hits.entry(id).or_default();
        hits.retain(|t| now.duration_since(*t) < WINDOW);
        if hits.len() >= LIMIT {
            return Err(WINDOW - now.duration_since(hits[0]));
        }
        hits.push(now);
        Ok(())
    }
}
"#;

const BUTTON_TSX: &str = r#"export function CheckoutButton({ onPay }: Props) {
  const [wait, setWait] = useCountdown();

  async function pay() {
    const res = await onPay();
    if (res.status === 429) setWait(Number(res.headers.get("Retry-After")));
  }

  return (
    <button onClick={pay} disabled={wait > 0} aria-live="polite">
      {wait > 0 ? `Try again in ${wait}s` : "Pay now"}
    </button>
  );
}
"#;

const TESTS_RS: &str = r#"#[test]
fn sixth_request_in_a_minute_is_limited() {
    let mut limiter = RateLimiter::default();
    let now = Instant::now();
    for _ in 0..5 {
        assert!(limiter.check(CUSTOMER, now).is_ok());
    }
    assert_eq!(limiter.check(CUSTOMER, now), Err(Duration::from_secs(60)));
}

#[test]
fn the_window_slides() {
    let mut limiter = RateLimiter::default();
    let start = Instant::now();
    for _ in 0..5 {
        limiter.check(CUSTOMER, start).unwrap();
    }
    assert!(limiter.check(CUSTOMER, start + WINDOW).is_ok());
}
"#;

const WIRED_RS: &str = r#"pub async fn checkout(cart: Cart, limits: &Limits) -> Result<Order, CheckoutError> {
    limits
        .check(cart.customer_id)
        .map_err(|retry_after| CheckoutError::RateLimited { retry_after })?;
    let order = Order::from(cart);
    payments::charge(&order).await?;
    Ok(order)
}
"#;

const RUNBOOK_MD: &str = r#"# Checkout rate limit

5 requests a minute per customer. Over the limit, checkout answers `429`
with `Retry-After`. A spike of `429`s usually means a client is retrying
without waiting.
"#;

/// The solo session's live preview: a wave equation on a grid, lit from its slopes. It drops
/// rain by frame count, so it moves at the video's pace however long a frame takes to render.
const WATER: &str = r#"// @state 400 225
// @slider damping 0.95 0.999 0.992
fn splash(cell: vec2i, at: vec2f, radius: f32) -> f32 {
  return 1.0 - smoothstep(0.0, radius, distance(vec2f(cell), at));
}
fn simulate(cell: vec2i) -> vec4f {
  let old = prev(cell);
  let near = prev(cell + vec2i(1, 0)).x + prev(cell - vec2i(1, 0)).x
    + prev(cell + vec2i(0, 1)).x + prev(cell - vec2i(0, 1)).x;
  var height = (near * 0.5 - old.y) * params.damping;
  if (u.frame % 24u == 1u) {
    let n = f32(u.frame / 24u) + 1.0;
    height += splash(cell, fract(n * vec2f(0.618, 0.414)) * u.state_size, 6.0) * 0.8;
  }
  if (u.mouse_down == 1u) { height += splash(cell, u.mouse_cell, 8.0) * 0.3; }
  return vec4f(height, old.x, 0.0, 0.0);
}
fn image(pixel: vec2f) -> vec4f {
  let uv = pixel / u.size;
  let e = 1.0 / u.state_size;
  let dx = sample_state(uv + vec2f(e.x, 0.0)).x - sample_state(uv - vec2f(e.x, 0.0)).x;
  let dy = sample_state(uv + vec2f(0.0, e.y)).x - sample_state(uv - vec2f(0.0, e.y)).x;
  let normal = normalize(vec3f(-dx * 5.0, -dy * 5.0, 1.0));
  let light = normalize(vec3f(-0.4, -0.6, 0.7));
  let water = mix(vec3f(0.01, 0.16, 0.24), vec3f(0.03, 0.46, 0.52), uv.y);
  let shade = (dot(normal, light) - light.z) * vec3f(0.35, 0.75, 0.8);
  let glint = pow(max(dot(reflect(-light, normal), vec3f(0.0, 0.0, 1.0)), 0.0), 30.0);
  return vec4f(water + shade + glint * 0.7, 1.0);
}"#;

const OLD_SEARCH_RS: &str = r#"pub async fn search(db: &Db, term: &str) -> Result<Vec<Product>> {
    db.query(
        "SELECT * FROM products WHERE lower(name) LIKE $1",
        &[&format!("%{}%", term.to_lowercase())],
    )
    .await
}
"#;

pub fn record(out: &Path) {
    std::fs::create_dir_all(out).unwrap();
    isolate();
    // Under the target dir, not the system temp dir: imports skip temp dirs.
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("demo");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let root = std::fs::canonicalize(root).unwrap();
    let shop = shop(&root);
    let shop_dir = shop.clone();

    let stage = Arc::new(Stage::default());
    let claude = history(&root, &shop);
    let mut providers: Vec<Arc<dyn AgentProvider>> = vec![
        Arc::new(DemoProvider {
            id: ProviderId::Claude,
            stage: stage.clone(),
            history: claude,
            computer: true,
        }),
        Arc::new(DemoProvider {
            id: ProviderId::Antigravity,
            stage: stage.clone(),
            history: Vec::new(),
            computer: false,
        }),
        Arc::new(DemoProvider {
            id: ProviderId::OpenCode,
            stage: stage.clone(),
            history: Vec::new(),
            computer: true,
        }),
    ];
    for id in [ProviderId::Codex, ProviderId::Grok, ProviderId::Copilot] {
        providers.push(Arc::new(DemoProvider {
            id,
            stage: stage.clone(),
            history: Vec::new(),
            computer: false,
        }));
    }
    saved_team(&root.join("data"));
    // `XADE_DEMO_THEME=light` records the light preset, to review it beside the dark one.
    let light = std::env::var("XADE_DEMO_THEME").as_deref() == Ok("light");
    if light {
        let data = root.join("data");
        std::fs::write(data.join("settings.json"), r#"{"theme_mode": "light"}"#).unwrap();
        std::fs::write(
            data.join("ui_state.json"),
            r#"{"appearance": 2, "seen_version": "999.0.0"}"#,
        )
        .unwrap();
    }
    let (_rt, mut launch) = xade::backend_with(&root.join("data"), providers).expect("backend");
    let mic = Mic::default();
    launch.voice = Some(mic.fakes());
    let workspace = shop.clone();
    let ui = Harness::builder()
        .with_size(SIZE)
        .with_pixels_per_point(SCALE)
        .with_step_dt(1.0 / FPS as f32)
        .with_max_steps(16)
        .with_accessibility_check(false)
        // The camera paints its own pointer.
        .with_render_cursor(false)
        // The harness's system theme; the app follows `theme_mode`, but egui's own widgets take
        // this one's visuals.
        .with_theme(if light {
            egui::Theme::Light
        } else {
            egui::Theme::Dark
        })
        .wgpu()
        .build_eframe(|cc| launch.into_app(cc, Some(workspace)));
    ui.state()
        .set_sandbox_exe(env!("CARGO_BIN_EXE_xade").into());
    // The water needs compute shaders, which a VM's GPU may lack. Set after the app has its
    // GPU, so only the shader's own process renders in software.
    std::env::set_var("LIBGL_ALWAYS_SOFTWARE", "1");
    let mut cam = Camera::new(ui, stage, shop, mic);

    team_and_solo(&mut cam, &shop_dir, out);
    // Last: it closes windows and turns animations on.
    themes(&mut cam, &root.join("data"), out);
    let _ = std::fs::remove_dir_all(&root);
}

/// The docs' picture of the New Team Session dialog, with the saved team picked.
fn team_dialog(cam: &mut Camera, out: &Path) {
    cam.click(EN.windows.top_team_menu);
    cam.run(10);
    cam.click_button(&icons::with(icons::PLUS, EN.windows.top_team_menu_new));
    cam.run_until_ui("the New Multi-Session modal", |c| {
        c.ui.query_by_label("New Team Session").is_some()
    });
    cam.run(10);
    cam.open_dropdown("New (one-off)");
    cam.click_row(TEAM_NAME);
    cam.run(30);
    cam.still(&out.join("modal.png"));
    cam.click(EN.windows.win_cancel);
    cam.run(10);
}

fn team_and_solo(cam: &mut Camera, shop: &Path, out: &Path) {
    cam.run_until_ui("the workspace's session window", |c| {
        c.ui.query_by_label(&icons::with(icons::AUTO, "Auto: OFF"))
            .is_some()
    });
    cam.run(30);

    // Before the camera rolls: the sidebar is open on Sessions and the solo session is already at work.
    open_tree(cam);
    background_sessions(cam);
    team_dialog(cam, out);
    cam.click(&icons::with(icons::AUTO, "Auto: OFF"));
    cam.ui
        .get_by_role(egui::accesskit::Role::MultilineTextInput)
        .click();
    cam.run(3);
    cam.type_text(SOLO_PROMPT, 200);
    cam.press(Modifiers::COMMAND, Key::Enter);
    cam.await_prompt(SOLO, 1);
    cam.ui.remove_cursor();
    let t = cam.now();
    let t = cam.think(t, SOLO, 15, 90);
    cam.run_until(t);

    cam.roll(&out.join("master.mp4"));
    cam.beat("Ask for a water engine");
    let end = solo_turn(cam, cam.now());
    cam.run_until(end);
    cam.beat("Play with it in the chat");
    play_water(cam);

    // One click starts the saved team.
    cam.beat("Start a saved team");
    cam.mime_click(EN.windows.top_team);
    // The team opens as a tab beside the solo session, off camera.
    cam.off_camera(|cam| {
        cam.click(EN.windows.top_team);
        cam.run_until_ui("the multi-session window", |c| {
            c.ui.query_by_label("Team").is_some()
        });
        cam.run(4);
    });
    cam.run(6);

    // Split the team to the right: the solo session stays on the left, behind its tab.
    cam.beat("Split the team to the right");
    cam.right_click_last_window_tab();
    cam.click("Split right");
    cam.run(30);

    // Brief the lead.
    cam.beat("Brief the lead");
    cam.dictate(Some("Team"), TEAM_PROMPT);
    cam.run(10);
    cam.press(Modifiers::COMMAND, Key::Enter);
    cam.await_prompt(NEON, 1);
    lead_plans(cam);

    // The hand-off reaches both teammates at once, when the lead's turn ends.
    cam.beat("The lead plans and hands off");
    cam.await_prompt(OPUS, 1);
    cam.await_prompt(FLASH, 1);
    let start = cam.now();
    let button_end = button(cam, start);
    let tests_end = wiring(cam, start);

    // Both at work, on the whole window.
    cam.run_until(start + 10);
    cam.beat("Teammates work in parallel");
    cam.run_until(start + 105);
    cam.still(&out.join("team.png"));

    // Then look over OpenCode's shoulder while its tests run.
    cam.run_until(tests_end - TESTS - 5);
    cam.beat("One teammate's tests run");
    cam.tab("v4-flash-1");
    cam.run_until(tests_end - 45);
    cam.still(&out.join("member.png"));
    cam.run_until(tests_end - 20);
    cam.tab("Team");

    // The green light goes back to the team, and the lead wraps up.
    cam.beat("The team reports and the lead wraps up");
    cam.await_prompt(NEON, 2);
    // The app reminds a teammate that did not report to the Lead; it needs no reply.
    cam.await_prompt(OPUS, 2);
    let t = cam.now();
    cam.done(t + 8, OPUS, 32_000);
    let summary = "Checkout is rate limited end to end:\n\n\
        | Piece | Owner |\n|---|---|\n\
        | Sliding-window limiter and runbook | @neon-1 |\n\
        | Countdown on the pay button | @opus-1 |\n\
        | Checkout wiring, 4 passing tests | @v4-flash-1 |\n\n\
        Review the diff whenever you're ready.";
    let t = cam.think(t + 8, NEON, 28, 640);
    let t = cam.stream(t, NEON, summary, 4);
    let t = cam.say(t, NEON, summary, None);
    let end = cam.done(t + 2, NEON, 44_000);
    cam.run_until(end.max(button_end) + 20);

    // A follow-up, as on any working day; its turn ends with the checks card.
    cam.beat("Ask for one more change, tested and committed");
    cam.focus_chat("Team");
    cam.type_text(FOLLOW_UP, 2);
    cam.run(10);
    let asked = cam.stage.prompts(NEON);
    cam.press(Modifiers::COMMAND, Key::Enter);
    cam.await_prompt(NEON, asked + 1);
    let end = verify(cam);
    cam.run_until(end);
    let show = EN.chat.result_show_checks_files;
    cam.run_until_ui("the checks card", |c| c.lowest(show).is_some());
    cam.run(FPS);
    // Committed for real once the card has its files, so the status bar agrees.
    git(shop, &["add", "."]);
    git(shop, &["commit", "-qm", "Rate limit checkout"]);

    cam.beat("Try the change in a live preview");
    open_checkout_beside(cam, out);
    try_checkout(cam);

    // Open the card and let it be read.
    cam.beat("Every check passed");
    let arrow = cam.lowest(show).expect("the card's arrow");
    cam.click_at(arrow);
    cam.point_at(arrow + egui::vec2(60.0, 40.0));
    cam.run(10);
    cam.still(&out.join("team-done.png"));
    cam.run(3 * FPS);
    cam.cut();
}

/// The finished team alone, checks card open, once in each built-in theme with its 3D effect, for
/// the site's Themes slide.
fn themes(cam: &mut Camera, data: &Path, out: &Path) {
    cam.click(&icons::with(icons::WORKSPACE, "Workspace"));
    cam.run(FPS);
    close_all_but(cam, "Add rate limiting");
    // Tests run without animations, which stops every effect, and may draw on a GPU the app
    // would time as too slow for one.
    xade::allow_slow_effects();
    cam.ui.ctx.all_styles_mut(|s| s.animation_time = 0.1);
    // A busy computer for Circuit to show, the same on every machine.
    let cores = (0..16).map(|n| 0.35 + 0.03 * n as f32).collect();
    let working = |quota| Some((true, Some(quota)));
    xade::pretend_effect_data(
        cores,
        [0.6, 0.75, 0.5],
        [working(0.2), working(0.35), working(0.15), None, None, None],
    );
    for (mode, visuals) in [
        ("abyss", egui::Theme::Dark),
        ("sunset", egui::Theme::Light),
        ("blood", egui::Theme::Dark),
        ("circuit", egui::Theme::Dark),
        ("light", egui::Theme::Light),
        ("dark", egui::Theme::Dark),
    ] {
        let settings = serde_json::json!({ "theme_mode": mode }).to_string();
        std::fs::write(data.join("settings.json"), settings).unwrap();
        cam.ui.ctx.set_theme(visuals);
        // The app notices the file, then loads the theme's picture or starts its effect, which
        // compiles on a thread of its own and fades in.
        for _ in 0..12 * FPS {
            std::thread::sleep(std::time::Duration::from_millis(20));
            cam.run(1);
        }
        cam.still(&out.join(format!("theme-{mode}.png")));
    }
}

/// Closes every window of the workspace except the one whose tab starts with `keep`.
fn close_all_but(cam: &mut Camera, keep: &str) {
    loop {
        let tabs: Vec<(String, egui::Rect)> = cam
            .ui
            .get_all_by_role(egui::accesskit::Role::Tab)
            .map(|n| {
                let label = NodeT::accesskit_node(&n).label().unwrap_or_default();
                (label, n.rect())
            })
            .collect();
        // The windows' tabs are the top row; a team's members have their own below.
        let top = tabs.iter().map(|t| t.1.top()).fold(f32::MAX, f32::min);
        let Some((_, tab)) = tabs
            .iter()
            .find(|(label, r)| (r.top() - top).abs() < 2.0 && !label.starts_with(keep))
        else {
            break;
        };
        cam.click_at(tab.center());
        cam.press(Modifiers::COMMAND, Key::W);
        cam.run(10);
        // A session still at work asks first.
        let confirm = EN.app.close_busy_button;
        if cam.ui.query_by_label(confirm).is_some() {
            cam.click(confirm);
            cam.run(10);
        }
    }
}

/// @neon-1 makes the follow-up change, runs every check, commits and closes with the report.
fn verify(cam: &mut Camera) -> u32 {
    let intro = "I'll map the limit to a `429` with the header, then check everything.";
    let t = cam.think(cam.now(), NEON, 14, 420);
    let t = cam.stream(t, NEON, intro, 3);
    let t = cam.say(t, NEON, intro, None);
    let mut t = cam.edit(t + 2, NEON, "src/error.rs", ERROR_RS, 14);
    for (command, output) in [
        ("cargo test", "test result: ok. 6 passed; 0 failed"),
        (
            "cargo clippy -- -D warnings",
            "Finished `dev` profile in 2.10s",
        ),
        ("cargo fmt --check", ""),
        ("npm test --prefix web", "Test Files  3 passed (3)"),
        (
            "git add -A && git commit -m \"Rate limit checkout\"",
            "[main 4f2a91c] Rate limit checkout",
        ),
    ] {
        t = cam.shell(t + 2, NEON, command, output, 16);
    }
    let done = "Committed. Try it: the sixth checkout in a minute has to wait.";
    let report = format!(
        "{done}\n\n```canvas Checkout\n{CHECKOUT_CANVAS}\n```\n\n```checks\n\
         pass | Tests | 6 passing, limiter and checkout | cargo test\n\
         pass | Clippy | No warnings | cargo clippy -- -D warnings\n\
         pass | Format | Style clean | cargo fmt --check\n\
         pass | Web tests | Countdown button | npm test --prefix web\n```"
    );
    let t = cam.think(t, NEON, 18, 640);
    let t = cam.stream(t, NEON, done, 3);
    let t = cam.say(t, NEON, &report, None);
    cam.done(t + 2, NEON, 46_000)
}

/// Closes the solo side and moves the reply's canvas, in a window of its own, to the right.
fn open_checkout_beside(cam: &mut Camera, out: &Path) {
    let open = EN.chat.rich_canvas_open_window;
    cam.run_until_ui("the canvas preview", |c| {
        c.ui.query_by_label(open).is_some()
    });
    // Closing a session still at work asks first, so the background ones finish unseen, after
    // the Sessions picture that shows them running.
    cam.off_camera(|cam| {
        home(cam, out);
        cam.click(&icons::with(icons::WORKSPACE, "Workspace"));
        cam.run(FPS);
        for (_, model, ..) in BACKGROUND {
            cam.done(cam.now() + 1, model, 24_000);
        }
        cam.run(10);
    });
    let menu = cam
        .ui
        .get_all_by_label(EN.windows.win_menu)
        .map(|n| n.rect().center())
        .min_by(|a, b| a.x.total_cmp(&b.x))
        .expect("the left pane's menu");
    cam.click_at(menu);
    cam.run(6);
    cam.click_containing(EN.windows.win_close);
    cam.run(4);
    cam.click(open);
    cam.run(4);
    let tab = cam
        .active_tabs()
        .into_iter()
        .find(|(label, _)| label.starts_with("Checkout"))
        .expect("the canvas window's tab")
        .1
        .center();
    cam.drag(&[tab, egui::pos2(SIZE[0] - 40.0, SIZE[1] / 2.0)]);
    cam.run(20);
}

/// Wakes the canvas window and pays twice.
fn try_checkout(cam: &mut Camera) {
    let w = &EN.chat;
    // The window is on the right; the card it came from offers the same control on the left.
    let interact = |c: &Camera| {
        c.ui.query_all_by_label(w.rich_canvas_interact)
            .map(|n| n.rect().center())
            .max_by(|a, b| a.x.total_cmp(&b.x))
    };
    cam.run_until_ui("the canvas window", |c| interact(c).is_some());
    let at = interact(cam).expect("the window's button");
    cam.click_at(at);
    cam.run_until_ui("the live canvas", |c| {
        c.ui.query_all_by_label(w.rich_canvas_freeze)
            .next()
            .is_some()
    });
    cam.run(6);
    let view = cam
        .ui
        .get_all_by_role_and_label(egui::accesskit::Role::Image, "Checkout")
        .map(|n| n.rect())
        .max_by(|a, b| a.center().x.total_cmp(&b.center().x))
        .expect("the page");
    // The page's Pay button, at its place in the 800x500 layout.
    let pay = view.min + view.size() * egui::vec2(616.0 / 800.0, 411.0 / 500.0);
    cam.click_at(pay);
    cam.run(30);
    cam.click_at(pay);
    cam.run(45);
}

/// Picks `cli`'s model beside the solo button, so the next new session starts on it.
fn pick_solo(cam: &mut Camera, cli: &str, model: &str) {
    cam.click(EN.windows.top_solo_menu);
    cam.run(4);
    cam.click_button(cli);
    cam.run(4);
    cam.click_button(model);
    cam.run(4);
    cam.press(Modifiers::NONE, Key::Escape);
    cam.run(4);
}

/// Starts the `BACKGROUND` sessions, each left in the middle of a command.
fn background_sessions(cam: &mut Camera) {
    for (cli, model, label, prompt, says, command) in BACKGROUND {
        pick_solo(cam, cli, label);
        let tabs = |c: &Camera| c.ui.get_all_by_role(egui::accesskit::Role::Tab).count();
        let before = tabs(cam);
        cam.ui.state_mut().new_session();
        cam.run_until_ui("the new session's tab", |c| tabs(c) > before);
        cam.run(10);
        cam.ui
            .get_by_role(egui::accesskit::Role::MultilineTextInput)
            .click();
        cam.run(3);
        cam.type_text(prompt, 200);
        cam.press(Modifiers::COMMAND, Key::Enter);
        cam.await_prompt(model, 1);
        let t = cam.say(cam.now() + 2, model, says, None);
        let input = serde_json::json!({ "command": command }).to_string();
        cam.tool_start(t, model, "Bash", input);
        cam.run(10);
    }
    pick_solo(cam, "Claude", "Opus 5.6");
    let first = cam
        .ui
        .get_all_by_role(egui::accesskit::Role::Tab)
        .find(|n| NodeT::accesskit_node(n).label().as_deref() == Some("New session"))
        .expect("the launch's session tab")
        .rect()
        .center();
    // A fresh chat at the end of the row, so the split leaves it in front.
    cam.click_at(first);
    cam.press(Modifiers::COMMAND, Key::W);
    cam.run(10);
    cam.ui.state_mut().new_session();
    cam.run(30);
}

/// @opus-1 puts the countdown on the pay button.
fn button(cam: &mut Camera, start: u32) -> u32 {
    let intro = "On it. I'll read `Retry-After` and keep the button off until it expires.";
    let t = cam.think(start, OPUS, 18, 210);
    let t = cam.stream(t, OPUS, intro, 2);
    let t = cam.say(t, OPUS, intro, None);
    let t = cam.edit(t + 4, OPUS, "web/CheckoutButton.tsx", BUTTON_TSX, 30);
    let done = "The button now counts down, **Try again in 42s**, then turns itself back on.\n\n\
        ```tsx\n<button disabled={wait > 0}>\n  {wait > 0 ? `Try again in ${wait}s` : \"Pay now\"}\n</button>\n```";
    let t = cam.think(t, OPUS, 36, 380);
    let t = cam.stream(t, OPUS, done, 2);
    let t = cam.say(t, OPUS, done, None);
    cam.done(t + 2, OPUS, 31_000)
}

/// @v4-flash-1 wires the limiter into checkout, tests it and tells the team. Returns the frame the
/// test run ends on.
fn wiring(cam: &mut Camera, start: u32) -> u32 {
    let intro = "I'll wire the limiter into checkout, then prove it with tests.";
    let t = cam.think(start + 6, FLASH, 40, 290);
    let t = cam.stream(t, FLASH, intro, 1);
    let t = cam.say(t, FLASH, intro, None);
    let read = serde_json::json!({ "file_path": "src/routes/checkout.rs" }).to_string();
    let t = cam.tool(t + 2, FLASH, "Read", read, CHECKOUT_RS, 14);
    let plan = "`checkout` has one entry point, so the check goes first, before any charge.";
    let t = cam.think(t, FLASH, 24, 480);
    let t = cam.stream(t, FLASH, plan, 1);
    let t = cam.say(t, FLASH, plan, None);
    let t = cam.patch(
        t + 4,
        FLASH,
        "src/routes/checkout.rs",
        CHECKOUT_RS,
        WIRED_RS,
        34,
    );
    let t = cam.edit(t + 4, FLASH, "tests/rate_limit.rs", TESTS_RS, 34);
    let tests_end = cam.shell(
        t + 4,
        FLASH,
        "cargo test rate_limit",
        "running 4 tests\n....\ntest result: ok. 4 passed; 0 failed",
        TESTS,
    );
    let green = "Tests are green, **4 passed**. Request six gets `429` with `Retry-After: 60`.";
    let report = "Checkout calls the limiter, and the tests are in `tests/rate_limit.rs`.";
    let t = cam.think(tests_end, FLASH, 15, 720);
    let t = cam.say(t, FLASH, report, Some(green));
    cam.done(t + 2, FLASH, 28_000);
    tests_end
}

fn lead_plans(cam: &mut Camera) {
    let intro = "I'll check how checkout is wired first.";
    let t = cam.think(cam.now(), NEON, 15, 340);
    let t = cam.stream(t, NEON, intro, 3);
    let t = cam.say(t, NEON, intro, None);
    let read = serde_json::json!({ "file_path": "src/routes/checkout.rs" }).to_string();
    let t = cam.tool(t + 2, NEON, "Read", read, CHECKOUT_RS, 10);
    let t = cam.edit(
        t + 2,
        NEON,
        "src/middleware/rate_limit.rs",
        RATE_LIMIT_RS,
        16,
    );
    let note = "A runbook note too, so on-call knows what a `429` means.";
    let t = cam.stream(t + 2, NEON, note, 2);
    let t = cam.say(t, NEON, note, None);
    let t = cam.edit(t + 2, NEON, "docs/rate-limit.md", RUNBOOK_MD, 20);
    let plan =
        "The limiter is in: **5 requests a minute** per customer. Handing off the UI and the wiring.";
    let t = cam.think(t, NEON, 8, 910);
    let t = cam.stream(t, NEON, plan, 4);
    let contract =
        "**Contract:** over the limit, `POST /checkout` answers `429` with `Retry-After`.\n\n\
        ```rust\nErr(CheckoutError::RateLimited { retry_after })\n```\n\
        - @opus-1: show a countdown on the pay button\n\
        - @v4-flash-1: wire it into checkout and test it";
    // A Lead's broadcast reaches only the teammates it names.
    let hand_off =
        format!("{plan}\n\n<broadcast to=\"@opus-1, @v4-flash-1\">\n{contract}\n</broadcast>");
    let t = cam.say(t, NEON, &hand_off, None);
    cam.done(t + 2, NEON, 41_000);
}

/// The solo session builds the water engine and answers with it, running in the chat.
fn solo_turn(cam: &mut Camera, start: u32) -> u32 {
    let read = serde_json::json!({ "file_path": "web/SaleBanner.tsx" }).to_string();
    let t = cam.tool(
        start + 6,
        SOLO,
        "Read",
        read,
        "export function SaleBanner() {}",
        14,
    );
    let intro = "A wave equation on a small grid does it, and you can try it right here:";
    let t = cam.think(t + 2, SOLO, 24, 640);
    let t = cam.stream(t, SOLO, intro, 3);
    let t = cam.say(
        t,
        SOLO,
        &format!("{intro}\n\n```shader Water\n{WATER}\n```"),
        None,
    );
    // A block of its own, so the Home card previews words and not shader source.
    let hint = "Drag across the water to push it. `damping` sets how long ripples last.";
    let t = cam.stream(t + 6, SOLO, hint, 3);
    let t = cam.say(t, SOLO, hint, None);
    cam.done(t + 3, SOLO, 52_000)
}

/// Runs the water and drags across it once.
fn play_water(cam: &mut Camera) {
    let w = &EN.chat;
    cam.run_until_ui("the water's Run button", |c| {
        c.ui.query_by_label(w.rich_shader_run).is_some()
    });
    cam.run(6);
    cam.click(w.rich_shader_run);
    cam.run_until_ui("the first frame of water", |c| {
        c.ui.query_by_label(w.rich_shader_capture).is_some()
            || c.ui.query_by_label(w.rich_shader_error_no_gpu).is_some()
    });
    assert!(
        cam.ui.query_by_label(w.rich_shader_error_no_gpu).is_none(),
        "no GPU or software renderer for the water"
    );
    cam.run(6);
    // The view sits under the header's buttons, as wide as they are spread.
    let stop = cam.ui.get_by_label(w.rich_shader_stop).rect();
    let badge = cam.ui.get_by_label(w.rich_shader_badge).rect();
    let width = (cam.ui.get_by_label(w.rich_show_source).rect().right() - badge.left()).min(640.0);
    let height = width * 9.0 / 16.0;
    let at =
        |x: f32, y: f32| egui::pos2(badge.left() + width * x, stop.bottom() + 8.0 + height * y);
    cam.drag(&[at(0.86, 0.20), at(0.25, 0.75)]);
}

/// Lets the sidebar settle on its Sessions tab, where the launched workspace opens by itself and
/// stays open for the whole video.
fn open_tree(cam: &mut Camera) {
    cam.run(15);
}

/// The Home grid, with the team listed as one card among older sessions.
fn home(cam: &mut Camera, out: &Path) {
    cam.click(&icons::with(icons::HOME, "Sessions"));
    // A lone workspace is selected at launch, which would hide the other projects' cards.
    cam.open_dropdown("acme-store");
    cam.click("All Workspaces");
    cam.run(FPS);
    cam.ui.remove_cursor();
    cam.run(2 * FPS);
    cam.still(&out.join("home.png"));
}

/// `SIZE`'s shape, a little larger: a half-height tile then holds the whole turn without
/// scrolling.
const TERMINALS_SIZE: [f32; 2] = [2120.0, 1192.0];

const TERMINALS_PROMPT: &str = "Answer 429 when a customer checks out too often.";

/// The demo shell's profile: a bare prompt (the system's names the machine and its user) and
/// made-up `cargo` output, since the demo has no toolchain.
const PROFILE: &str = r#"PS1='$ '
export GIT_PAGER=cat
cargo() {
  G='\033[1;32m'; g='\033[32m'; y='\033[33m'; c='\033[36m'; d='\033[2m'; r='\033[0m'
  if [ "$1" = test ]; then
    printf '%b\n' \
      "${G}   Compiling${r} acme-store v0.4.0" \
      "${G}    Finished${r} \`test\` profile in 1.84s" \
      "${G}     Running${r} tests/rate_limit.rs" \
      "" \
      "running 6 tests" \
      "test allows_five_requests_a_minute ... ${g}ok${r}" \
      "test sixth_request_is_limited ...... ${g}ok${r}" \
      "test the_window_slides ............. ${g}ok${r}" \
      "test customers_are_independent ..... ${g}ok${r}" \
      "test answers_429_with_retry_after .. ${g}ok${r}" \
      "test charge_is_skipped_when_limited  ${g}ok${r}" \
      "" \
      "test result: ${g}ok${r}. 6 passed; 0 failed; finished in 0.02s"
  fi
}
"#;

/// One session and three terminals (tests, Claude Code and Antigravity), tiled two by two: the
/// carousel's terminal screenshot. The two CLIs are the real ones installed on this machine.
pub fn record_terminals(out: &Path) {
    std::fs::create_dir_all(out).unwrap();
    // Read before `isolate` hides them: `agy` needs the real home to be signed in.
    let real_home = std::env::var("HOME").expect("HOME");
    let user = std::env::var("USER").expect("USER");
    let claude = installed("claude");
    let agy = installed("agy");
    let private = private_words(&user);
    let home = isolate();
    // Claude Code starts from an empty config folder with a made-up key and nowhere to send it,
    // so it has no account, organization or announcement to show.
    let config = home.join("claude");
    std::fs::create_dir_all(&config).unwrap();
    let seeded = serde_json::json!({
        "hasCompletedOnboarding": true,
        "theme": "dark",
        "customApiKeyResponses": { "approved": [&DEMO_KEY[DEMO_KEY.len() - 20..]] },
        "projects": { "/private/tmp/xade-demo/acme-store": { "hasTrustDialogAccepted": true } },
    });
    std::fs::write(config.join(".claude.json"), seeded.to_string()).unwrap();
    // `agy` shows the signed-in account, so its screen passes through a filter.
    let redact = home.join("redact.py");
    std::fs::write(&redact, include_str!("redact.py")).unwrap();
    // Each CLI starts from a clean environment and clears the command line that started it.
    let cli = |name: &str, command: String, vars: String| {
        format!(
            "{name}() {{ clear; env -i USER=demo PATH=\"$PATH\" TERM=xterm-256color \
             COLORTERM=truecolor LANG=en_US.UTF-8 {vars} {command}; }}\n",
        )
    };
    let claude_vars = format!(
        "HOME='{0}' CLAUDE_CONFIG_DIR='{0}' ANTHROPIC_API_KEY={DEMO_KEY} \
         ANTHROPIC_BASE_URL=http://127.0.0.1:9 IS_DEMO=1",
        config.display()
    );
    let agy_vars = format!("HOME='{real_home}' USER='{user}'");
    let profile = [
        PROFILE,
        &cli("claude", format!("'{}'", claude.display()), claude_vars),
        &cli(
            "agy",
            format!(
                "/usr/bin/python3 -I '{}' '{}'",
                redact.display(),
                agy.display()
            ),
            agy_vars,
        ),
    ]
    .concat();
    std::fs::write(home.join(".profile"), profile).unwrap();
    // A path the CLIs can show in a public picture.
    let root = PathBuf::from("/tmp/xade-demo");
    let _ = std::fs::remove_dir_all(&root);
    let data = root.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let root = std::fs::canonicalize(root).unwrap();
    let shop = shop(&root);
    std::fs::write(
        data.join("settings.json"),
        r#"{"terminal_shell": "/bin/sh"}"#,
    )
    .unwrap();
    // Otherwise the settings pass for an older version's and the release notes open.
    std::fs::write(
        data.join("ui_state.json"),
        r#"{"appearance": 2, "seen_version": "999.0.0"}"#,
    )
    .unwrap();

    let stage = Arc::new(Stage::default());
    let providers: Vec<Arc<dyn AgentProvider>> = vec![Arc::new(DemoProvider {
        id: ProviderId::Claude,
        stage: stage.clone(),
        history: Vec::new(),
        computer: true,
    })];
    let (_rt, mut launch) = xade::backend_with(&root.join("data"), providers).expect("backend");
    let mic = Mic::default();
    launch.voice = Some(mic.fakes());
    let workspace = shop.clone();
    let ui = Harness::builder()
        .with_size(TERMINALS_SIZE)
        .with_pixels_per_point(SCALE)
        .with_step_dt(1.0 / FPS as f32)
        .with_max_steps(16)
        .with_accessibility_check(false)
        .wgpu()
        .build_eframe(|cc| launch.into_app(cc, Some(workspace)));
    let mut cam = Camera::new(ui, stage, shop, mic);

    cam.run_until_ui("the workspace's session window", |c| {
        c.ui.query_by_label(&icons::with(icons::AUTO, "Auto: OFF"))
            .is_some()
    });
    cam.run(30);
    open_tree(&mut cam);
    cam.click(&icons::with(icons::AUTO, "Auto: OFF"));
    cam.ui
        .get_by_role(egui::accesskit::Role::MultilineTextInput)
        .click();
    cam.run(3);

    // The terminals open before anything is printed, so no output is cut by the re-tiling.
    for count in 1..=3 {
        if count == 1 {
            cam.type_text(TERMINALS_PROMPT, 200);
            cam.press(Modifiers::COMMAND, Key::Enter);
            cam.await_prompt(SOLO, 1);
            cam.ui.remove_cursor();
        }
        if count == 3 {
            // The session's pane takes the third, under it.
            let (_, tab) = cam
                .active_tabs()
                .into_iter()
                .find(|(l, _)| l.starts_with("Answer 429"))
                .expect("the session's tab");
            cam.click_at(tab.center());
        }
        let before = cam.active_tabs();
        cam.press(Modifiers::COMMAND | Modifiers::SHIFT, Key::T);
        cam.run_until_ui("the shell's prompt", |c| {
            let screens = c.ui.state().terminal_screens();
            screens.len() == count && screens.iter().all(|(_, text)| text.contains('$'))
        });
        // A new terminal is a tab of the focused pane; split it out to fill the grid.
        cam.right_click_new_tab(&before);
        cam.click(if count == 1 {
            "Split right"
        } else {
            "Split down"
        });
        cam.run(30);
    }

    let t = cam.now();
    let t = cam.patch(
        t + 2,
        SOLO,
        "src/routes/checkout.rs",
        CHECKOUT_RS,
        WIRED_RS,
        6,
    );
    let done = "Done. Request six in a minute now gets `429` with `Retry-After`.";
    let t = cam.say(t, SOLO, done, None);
    let end = cam.done(t + 2, SOLO, 24_000);
    cam.run_until(end + 10);

    // The three terminals' tiles, found by their tabs now that the panes are split.
    let mut tiles: Vec<Pos2> = cam
        .active_tabs()
        .into_iter()
        .filter(|(l, _)| !l.starts_with("Answer 429"))
        .map(|(_, r)| r.center() + egui::vec2(0.0, 120.0))
        .collect();
    tiles.sort_by(|a, b| (a.x, a.y).partial_cmp(&(b.x, b.y)).unwrap());
    // Under the session, top right, bottom right.
    for (tile, (command, shown)) in tiles.into_iter().zip([
        ("cargo test", "test result"),
        ("claude", "Claude Code"),
        ("agy", "Antigravity"),
    ]) {
        cam.click_at(tile);
        if command == "cargo test" {
            cam.type_text("clear", 200);
            cam.press(Modifiers::NONE, Key::Enter);
            cam.run(10);
        }
        cam.type_text(command, 200);
        cam.press(Modifiers::NONE, Key::Enter);
        cam.run_until_ui(command, |c| {
            let screens = c.ui.state().terminal_screens();
            screens
                .iter()
                .any(|(_, text)| text.contains(shown) || text.contains("trust"))
        });
        cam.run(3 * FPS);
        // A CLI asks once whether to trust a new folder; the default answer is yes.
        let asks = cam.ui.state().terminal_screens();
        if asks.iter().any(|(_, text)| text.contains("trust")) {
            if asks.iter().any(|(_, text)| text.contains("❯ No, exit")) {
                cam.press(Modifiers::NONE, Key::ArrowDown);
                cam.run(FPS);
            }
            cam.press(Modifiers::NONE, Key::Enter);
        }
        cam.run_until_ui(command, |c| {
            let screens = c.ui.state().terminal_screens();
            screens
                .iter()
                .any(|(_, text)| text.contains(shown) && !text.contains("trust"))
        });
    }
    // The start screens finish drawing.
    for _ in 0..10 * FPS {
        std::thread::sleep(std::time::Duration::from_millis(20));
        cam.run(1);
    }
    for (_, screen) in cam.ui.state().terminal_screens() {
        assert_public(&screen, &private);
    }
    cam.ui.remove_cursor();
    cam.run(2 * FPS);
    cam.still(&out.join("terminals.png"));
    drop(cam);
    let _ = std::fs::remove_dir_all(&root);
}

/// Not a real key: it only makes Claude Code start without an account.
const DEMO_KEY: &str = "sk-ant-api03-demo-000000000000000000000000";

/// Where `name` is installed, found before `isolate` narrows `PATH`.
fn installed(name: &str) -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").expect("PATH"))
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
        .unwrap_or_else(|| panic!("{name} is installed and signed in"))
}

/// What must not show in a public picture: the user's account and git names.
fn private_words(user: &str) -> Vec<String> {
    let git = ["user.name", "user.email"].into_iter().filter_map(|key| {
        let output = Command::new("git").args(["config", key]).output().ok()?;
        String::from_utf8(output.stdout).ok()
    });
    git.chain([user.to_string()])
        .flat_map(|value| {
            value
                .split(|c: char| !c.is_alphanumeric())
                .filter(|word| word.len() > 3 && *word != "gmail")
                .map(str::to_lowercase)
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Stops the recording before it saves personal data. Never prints what it found.
fn assert_public(screen: &str, private: &[String]) {
    let lower = screen.to_lowercase();
    let email = lower.split_whitespace().any(|w| {
        !w.contains("@example.com")
            && w.split_once('@')
                .is_some_and(|(a, b)| !a.is_empty() && b.contains('.'))
    });
    let named = private.iter().any(|word| lower.contains(word.as_str()));
    assert!(
        !email && !named && !lower.contains("claude team") && !lower.contains("policy"),
        "a terminal shows personal data (email: {email}, name: {named}); not saving the picture"
    );
}

/// Keeps the app away from this machine: no real CLI, history or home folder.
pub fn isolate() -> PathBuf {
    let home = std::env::temp_dir().join(format!("xade-demo-home-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    std::env::set_var("HOME", &home);
    std::env::set_var("PATH", "/usr/bin:/bin");
    home
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(dir)
        .args(["-c", "user.name=demo", "-c", "user.email=demo@example.com"])
        .args(args)
        .status()
        .expect("git is installed");
    assert!(status.success(), "git {args:?} failed");
}

/// The made-up project the sessions work in: a real git repository, so the status bar and the
/// change summaries are real.
pub fn shop(root: &Path) -> PathBuf {
    let dir = root.join("acme-store");
    for (name, text) in [
        ("README.md", "# Acme Store\n"),
        ("Cargo.toml", "[package]\nname = \"acme-store\"\n"),
        ("src/routes/checkout.rs", CHECKOUT_RS),
        ("src/search.rs", OLD_SEARCH_RS),
        ("tests/checkout.rs", "// checkout tests\n"),
        (
            "web/CheckoutButton.tsx",
            "export function CheckoutButton() {}\n",
        ),
        ("migrations/0041_orders.sql", "-- orders\n"),
        ("scripts/bench-search.sh", "#!/bin/sh\n"),
    ] {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-qm", "Initial commit"]);
    dir
}

/// Older sessions for the Home grid.
fn history(root: &Path, shop: &Path) -> Vec<ImportedSession> {
    let web = root.join("web-app");
    let payments = root.join("payments-api");
    std::fs::create_dir_all(&web).unwrap();
    std::fs::create_dir_all(&payments).unwrap();
    let session = |i: usize, cwd: &Path, title: &str, model: &str, hours: i64, reply: &str| {
        let at = OffsetDateTime::now_utc() - time::Duration::hours(hours);
        let message = |role, text: &str| ImportedMessage {
            role,
            content_text: text.into(),
            tool_name: None,
            tool_use_id: None,
            tool_payload_json: None,
            is_error: false,
            created_at: at,
        };
        ImportedSession {
            provider_session_id: format!("past-{i}"),
            cwd: cwd.into(),
            title: title.into(),
            model_id: model.into(),
            created_at: at,
            updated_at: at,
            usage: UsageTotals::default(),
            messages: vec![message(Role::User, title), message(Role::Assistant, reply)],
        }
    };
    vec![
        session(1, shop, "Fix token expiry bug", OPUS, 1, "`verify()` never checked the `exp` claim. It now rejects expired tokens, and a new test covers an expired token and a valid one.\n\n- `auth/verify.rs`: compare `exp` with the clock, allowing 30s of skew\n- `auth/refresh.rs`: a refresh no longer extends a dead token\n\nAll 18 auth tests pass."),
        session(2, &web, "Why is the build slow on CI?", SONNET, 3, "The cache key ignored the lockfile, so every run reinstalled dependencies. Keying on the lockfile hash cut the install step from 94s to 6s.\n\n- Cache key: lockfile hash and Node version\n- Build and test now run as parallel jobs\n\nA full run went from 7m 40s to 3m 05s."),
        session(3, &payments, "Rename Account to Workspace", OPUS, 26, "Renamed the type, its table and 14 call sites. The migration keeps the old name as a view for one release so rollbacks stay safe.\n\n- Migration `0043` renames the table and its indexes\n- The API accepts `account_id` until the next version\n\nType check and the billing tests pass."),
        session(4, &web, "Flaky e2e test on Safari", SONNET, 50, "The test raced the animation. Waiting for the transition end event instead of a fixed timeout made it pass 200 runs in a row.\n\n- The drawer test waits for `transitionend`\n- The same helper replaces four other sleeps\n\nThe suite is 11s faster."),
        session(5, shop, "Add request logging middleware", SOLO, 5, "Added a middleware that logs each request's method, path, status and duration, and wired it in where the router is built.\n\n- Request ids are passed on to the payments API\n- Health checks are left out of the log\n- Slow requests over 500 ms log a warning"),
        session(6, &web, "Audit accessibility of the nav", SONNET, 28, "Contrast passes. The menu button had no accessible name and focus was lost when the drawer closed. Both are fixed.\n\n- The button is named \"Open menu\" and reports its state\n- Closing the drawer returns focus to the button\n- Escape closes it"),
        session(7, &payments, "Write release notes for v2.3", SOLO, 8, "Grouped the changes into Added, Changed and Fixed, with the user-facing items first, and linked each entry to its pull request.\n\n- **Added:** saved carts, gift notes at checkout\n- **Changed:** faster product search\n- **Fixed:** tax on promo codes, a double charge on retry"),
    ]
}
