//! What happens on screen. A team of three CLIs adds rate limiting to a shop, on the left: the
//! lead plans and hands off, all three work at once, and a broadcast brings the work back
//! together. Beside it a solo session fixes a slow search and charts the result, and the file tree
//! marks what both change. All names and code are made up.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use egui::{Key, Modifiers, Pos2};
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use time::OffsetDateTime;
use xade::icons;
use xade_core::{
    AgentProvider, Effort, ImportedMessage, ImportedSession, ProviderId, Role, SavedTeam,
    SavedTeamMember, TeamId, UsageTotals,
};
use xade_runtime::TeamStore;

use crate::provider::{DemoProvider, Stage, FABLE, FLASH, NEON, OPUS, SONNET};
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
    };
    let team = SavedTeam {
        id: TeamId::new(),
        name: TEAM_NAME.into(),
        members: vec![
            member(ProviderId::Antigravity, NEON),
            member(ProviderId::Claude, OPUS),
            member(ProviderId::OpenCode, FLASH),
        ],
    };
    TeamStore::new(data)
        .save(&team)
        .expect("save the demo team")
}

const SOLO_PROMPT: &str = "Product search takes 2s on big catalogs. Find out why and fix it.";
const TEAM_TARGET: &str = "#neon-1: ";
const TEAM_PROMPT: &str = "Add rate limiting to checkout. Plan it, then hand the rest to the team.";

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

const MIGRATION_SQL: &str = r#"CREATE EXTENSION IF NOT EXISTS pg_trgm;

CREATE INDEX CONCURRENTLY products_name_trgm
    ON products USING gin (name gin_trgm_ops);
"#;

const SEARCH_RS: &str = r#"pub async fn search(db: &Db, term: &str) -> Result<Vec<Product>> {
    db.query(
        "SELECT id, name, price FROM products
         WHERE name ILIKE $1 ORDER BY similarity(name, $2) DESC LIMIT 20",
        &[&format!("%{term}%"), &term],
    )
    .await
}
"#;

/// The solo session's closing picture: one measure, so the old value is gray and the new one jade.
const LATENCY_CHART: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="520" height="168" viewBox="0 0 520 168" font-family="sans-serif">
  <text x="16" y="30" font-size="17" font-weight="bold" fill="#0f172a">Product search, p95 latency</text>
  <text x="16" y="51" font-size="13" fill="#64748b">1.2M rows, before and after the trigram index</text>
  <text x="16" y="91" font-size="14" fill="#475569">Before</text>
  <path d="M80 74H416a4 4 0 0 1 4 4V94a4 4 0 0 1-4 4H80Z" fill="#94a3b8"/>
  <text x="430" y="91" font-size="14" font-weight="bold" fill="#0f172a">1,874 ms</text>
  <text x="16" y="133" font-size="14" fill="#475569">After</text>
  <rect x="80" y="116" width="3" height="24" fill="#059669"/>
  <text x="93" y="133" font-size="14" font-weight="bold" fill="#0f172a">11 ms</text>
  <text x="146" y="133" font-size="13" fill="#64748b">170× faster</text>
  <path d="M80 66V148" stroke="#cbd5e1" stroke-width="1"/>
</svg>"##;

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

    let stage = Arc::new(Stage::default());
    let claude = history(&root, &shop);
    let providers: Vec<Arc<dyn AgentProvider>> = vec![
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
    let mut cam = Camera::new(ui, stage, shop, mic);

    team_and_solo(&mut cam, out);
    home(&mut cam, out);
    let _ = std::fs::remove_dir_all(&root);
}

fn team_and_solo(cam: &mut Camera, out: &Path) {
    cam.run_until_ui("the workspace's session window", |c| {
        c.ui.query_by_label(&icons::with(icons::AUTO, "Auto: OFF"))
            .is_some()
    });
    cam.run(30);

    // Before the camera rolls: the sidebar is open on Sessions and the solo session is already at work.
    open_tree(cam);
    cam.click(&icons::with(icons::AUTO, "Auto: OFF"));
    cam.ui
        .get_by_role(egui::accesskit::Role::MultilineTextInput)
        .click();
    cam.run(3);
    cam.type_text(SOLO_PROMPT, 200);
    cam.press(Modifiers::COMMAND, Key::Enter);
    cam.await_prompt(FABLE, 1);
    cam.ui.remove_cursor();
    let t = cam.now();
    let t = cam.think(t, FABLE, 15, 90);
    let t = cam.stream(
        t,
        FABLE,
        "I'll look at the query before touching anything.",
        3,
    );
    let solo = cam.say(
        t,
        FABLE,
        "I'll look at the query before touching anything.",
        None,
    );
    cam.run_until(solo + 4);

    cam.roll(&out.join("master.mp4"));
    solo_turn(cam, cam.now());

    // Pick the team.
    cam.beat("Start a saved team");
    cam.run(10);
    cam.click("Multi");
    cam.run_until_ui("the New Multi-Session modal", |c| {
        c.ui.query_by_label("New Multi-Session").is_some()
    });
    cam.run(10);
    cam.open_dropdown("New (one-off)");
    cam.click_containing(TEAM_NAME);
    cam.run(30);
    cam.still(&out.join("modal.png"));
    cam.mime_click("Start Multi-Session");
    // The team opens as a tab beside the solo session, off camera.
    cam.off_camera(|cam| {
        cam.click("Start Multi-Session");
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
    cam.focus_chat("Team");
    cam.type_text(TEAM_TARGET, 1);
    cam.run(6);
    cam.dictate(Some("Team"), TEAM_PROMPT);
    cam.run(10);
    cam.press(Modifiers::COMMAND, Key::Enter);
    cam.await_prompt(NEON, 1);
    lead_plans(cam);

    // The hand-off reaches both teammates at once, while the lead keeps going.
    cam.beat("The lead plans and hands off");
    cam.await_prompt(OPUS, 1);
    cam.await_prompt(FLASH, 1);
    let start = cam.now();
    let button_end = button(cam, start);
    let lead_end = runbook(cam, start);
    let tests_end = wiring(cam, start);

    // All three at work, on the whole window.
    cam.run_until(start + 10);
    cam.beat("All three work at once");
    cam.run_until(start + 105);
    cam.still(&out.join("team.png"));

    // Then look over OpenCode's shoulder while its tests run.
    cam.run_until(tests_end - TESTS - 5);
    cam.beat("One teammate's tests run");
    cam.tab("#v4-flash-1");
    cam.run_until(tests_end - 45);
    cam.still(&out.join("member.png"));
    cam.run_until(tests_end - 20);
    cam.tab("Team");

    // The green light goes back to the team, and the lead wraps up.
    cam.beat("The team reports and the lead wraps up");
    cam.await_prompt(NEON, 2);
    cam.await_prompt(OPUS, 2);
    let t = cam.now();
    cam.done(t + 8, OPUS, 32_000);
    let summary = "Checkout is rate limited end to end:\n\n\
        | Piece | Owner |\n|---|---|\n\
        | Sliding-window limiter and runbook | #neon-1 |\n\
        | Countdown on the pay button | #opus-1 |\n\
        | Checkout wiring, 4 passing tests | #v4-flash-1 |\n\n\
        Review the diff whenever you're ready.";
    let t = cam.think(t, NEON, 28, 640);
    let t = cam.stream(t, NEON, summary, 4);
    let t = cam.say(t, NEON, summary, None);
    let end = cam.done(t + 2, NEON, 44_000);
    cam.run_until(end.max(button_end).max(lead_end) + 15);
    cam.still(&out.join("team-done.png"));
    cam.run(2 * FPS);
    cam.cut();
}

/// #opus-1 puts the countdown on the pay button.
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

/// #neon-1 documents the limit while the others build.
fn runbook(cam: &mut Camera, start: u32) -> u32 {
    let intro = "While they build, I'll write a runbook note so on-call knows what a `429` means.";
    let t = cam.think(start + 2, NEON, 44, 420);
    let t = cam.stream(t, NEON, intro, 1);
    let t = cam.say(t, NEON, intro, None);
    let t = cam.edit(t + 2, NEON, "docs/rate-limit.md", RUNBOOK_MD, 30);
    let added = "Runbook added. I'll wait for their results.";
    let t = cam.think(t, NEON, 22, 560);
    let t = cam.stream(t, NEON, added, 1);
    let t = cam.say(t, NEON, added, None);
    cam.done(t + 2, NEON, 41_000)
}

/// #v4-flash-1 wires the limiter into checkout, tests it and tells the team. Returns the frame the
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
    let test = serde_json::json!({ "command": "cargo test rate_limit" }).to_string();
    let tests_end = cam.tool(
        t + 4,
        FLASH,
        "Bash",
        test,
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
    let plan =
        "The limiter is in: **5 requests a minute** per customer. Handing off the UI and the wiring.";
    let t = cam.think(t, NEON, 8, 910);
    let t = cam.stream(t, NEON, plan, 4);
    let contract =
        "**Contract:** over the limit, `POST /checkout` answers `429` with `Retry-After`.\n\n\
        ```rust\nErr(CheckoutError::RateLimited { retry_after })\n```\n\
        - #opus-1: show a countdown on the pay button\n\
        - #v4-flash-1: wire it into checkout and test it";
    cam.say(t, NEON, plan, Some(contract));
}

/// The solo session's work, paced to finish soon after the camera pulls back out.
fn solo_turn(cam: &mut Camera, start: u32) {
    let read = serde_json::json!({ "file_path": "src/search.rs" }).to_string();
    let t = cam.tool(start + 10, FABLE, "Read", read, OLD_SEARCH_RS, 30);
    let explain = serde_json::json!({
        "command": "psql -c \"EXPLAIN ANALYZE SELECT * FROM products WHERE lower(name) LIKE '%lamp%'\""
    })
    .to_string();
    let t = cam.tool(
        t + 10,
        FABLE,
        "Bash",
        explain,
        "Seq Scan on products  (actual time=0.031..1874.220 rows=312)",
        60,
    );
    let found = "Found it. `lower(name) LIKE '%…%'` can't use any index, so every search is a \
        **sequential scan** of 1.2M rows (1.9s). A trigram index fixes that, and `SELECT *` can go too.";
    let t = cam.think(t + 5, FABLE, 40, 450);
    let t = cam.stream(t, FABLE, found, 3);
    let t = cam.say(t, FABLE, found, None);
    let t = cam.edit(
        t + 15,
        FABLE,
        "migrations/0042_search_index.sql",
        MIGRATION_SQL,
        40,
    );
    let t = cam.edit(t + 20, FABLE, "src/search.rs", SEARCH_RS, 40);
    let again = serde_json::json!({ "command": "./scripts/bench-search.sh" }).to_string();
    let t = cam.tool(
        t + 20,
        FABLE,
        "Bash",
        again,
        "p95 before: 1874 ms\np95 after:    11 ms",
        55,
    );
    // The chart arrives whole with its finished block. The list is a block of its own, so the
    // Home card, which shows the end of the last one, previews words and not SVG source.
    let fixed = "Search is down from **1.9s to 11ms** at p95:";
    let charted = format!("{fixed}\n\n```svg\n{LATENCY_CHART}\n```");
    let changes = "What changed:\n\n\
        - A GIN trigram index on `products.name`, built `CONCURRENTLY` so writes keep flowing.\n\
        - `ILIKE` replaces `lower(name) LIKE`, and results are ranked by similarity.\n\
        - Only the three columns the page shows are selected.";
    let t = cam.think(t + 5, FABLE, 20, 820);
    let t = cam.stream(t, FABLE, fixed, 5);
    let t = cam.say(t, FABLE, &charted, None);
    let t = cam.stream(t + 8, FABLE, changes, 5);
    let t = cam.say(t, FABLE, changes, None);
    cam.done(t + 3, FABLE, 52_000);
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
const TERMINALS_SIZE: [f32; 2] = [2120.0, 1160.0];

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
  else
    printf '%b\n' \
      "${G}    Finished${r} \`dev\` profile in 0.62s" \
      "${G}     Running${r} \`target/debug/acme-store\`" \
      "" \
      " ${g}INFO${r} listening on ${c}http://127.0.0.1:3000${r}" \
      "" \
      " ${c}GET ${r} /products?q=lamp  ${g}200${r}  ${d}11ms${r}" \
      " ${c}GET ${r} /cart             ${g}200${r}  ${d} 3ms${r}" \
      " ${y}POST${r} /checkout         ${g}201${r}  ${d}42ms${r}" \
      " ${c}GET ${r} /orders/1042      ${g}200${r}  ${d} 5ms${r}" \
      " ${y}POST${r} /checkout         \033[31m429\033[0m  ${d} 1ms${r}" \
      " ${y}WARN${r} rate limited customer=4821 retry_after=60" \
      " ${c}GET ${r} /health           ${g}200${r}  ${d} 0ms${r}"
    # A server stays in the foreground.
    sleep 600
  fi
}
"#;

/// One session and three terminals, tiled two by two: the carousel's terminal screenshot.
pub fn record_terminals(out: &Path) {
    std::fs::create_dir_all(out).unwrap();
    let home = isolate();
    std::fs::write(home.join(".profile"), PROFILE).unwrap();
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("demo-terminals");
    let _ = std::fs::remove_dir_all(&root);
    let data = root.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let root = std::fs::canonicalize(root).unwrap();
    let shop = shop(&root);
    history_graph(&shop);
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
            cam.await_prompt(FABLE, 1);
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
        FABLE,
        "src/routes/checkout.rs",
        CHECKOUT_RS,
        WIRED_RS,
        6,
    );
    let done = "Done. Request six in a minute now gets `429` with `Retry-After`.";
    let t = cam.say(t, FABLE, done, None);
    let end = cam.done(t + 2, FABLE, 24_000);
    cam.run_until(end + 10);

    // The three terminals' tiles, found by their tabs now that the panes are split.
    let mut tiles: Vec<Pos2> = cam
        .active_tabs()
        .into_iter()
        .filter(|(l, _)| !l.starts_with("Answer 429"))
        .map(|(_, r)| r.center() + egui::vec2(0.0, 120.0))
        .collect();
    tiles.sort_by(|a, b| (a.x, a.y).partial_cmp(&(b.x, b.y)).unwrap());
    for (tile, (command, shown)) in tiles.into_iter().zip([
        ("cargo test", "test result"),
        ("cargo run", "/health"),
        (
            "git status -s && git log --oneline --graph -7",
            "Initial commit",
        ),
    ]) {
        cam.click_at(tile);
        cam.type_text("clear", 200);
        cam.press(Modifiers::NONE, Key::Enter);
        cam.run(10);
        cam.type_text(command, 200);
        cam.press(Modifiers::NONE, Key::Enter);
        cam.run_until_ui(command, |c| {
            let screens = c.ui.state().terminal_screens();
            screens.iter().any(|(_, text)| text.contains(shown))
        });
    }
    cam.ui.remove_cursor();
    cam.run(2 * FPS);
    cam.still(&out.join("terminals.png"));
    drop(cam);
    let _ = std::fs::remove_dir_all(&root);
}

/// A branch and a merge, so `git log --graph` has a graph to draw.
fn history_graph(shop: &Path) {
    let commit = |file: &str, text: &str, message: &str| {
        let path = shop.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        git(shop, &["add", "."]);
        git(shop, &["commit", "-qm", message]);
    };
    git(shop, &["checkout", "-qb", "rate-limit"]);
    commit(
        "src/middleware/rate_limit.rs",
        RATE_LIMIT_RS,
        "Add a sliding-window rate limiter",
    );
    commit(
        "docs/rate-limit.md",
        RUNBOOK_MD,
        "Document the checkout limit",
    );
    git(shop, &["checkout", "-q", "main"]);
    commit(
        "src/search.rs",
        SEARCH_RS,
        "Rank search results by similarity",
    );
    git(
        shop,
        &[
            "merge",
            "-q",
            "--no-ff",
            "-m",
            "Merge rate-limit",
            "rate-limit",
        ],
    );
    commit(
        "migrations/0042_search_index.sql",
        MIGRATION_SQL,
        "Index product names",
    );
    // Not committed, for `git status`.
    std::fs::write(shop.join("tests/rate_limit.rs"), TESTS_RS).unwrap();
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
        session(1, shop, "Fix token expiry bug", OPUS, 1, "`verify()` never checked the `exp` claim. It now rejects expired tokens, and a new test covers an expired token and a valid one."),
        session(2, &web, "Why is the build slow on CI?", SONNET, 3, "The cache key ignored the lockfile, so every run reinstalled dependencies. Keying on the lockfile hash cut the install step from 94s to 6s."),
        session(3, &payments, "Rename Account to Workspace", OPUS, 26, "Renamed the type, its table and 14 call sites. The migration keeps the old name as a view for one release so rollbacks stay safe."),
        session(4, &web, "Flaky e2e test on Safari", SONNET, 50, "The test raced the animation. Waiting for the transition end event instead of a fixed timeout made it pass 200 runs in a row."),
        session(5, shop, "Add request logging middleware", FABLE, 5, "Added a middleware that logs each request's method, path, status and duration, and wired it in where the router is built."),
        session(6, &web, "Audit accessibility of the nav", SONNET, 28, "Contrast passes. The menu button had no accessible name and focus was lost when the drawer closed. Both are fixed."),
        session(7, &payments, "Write release notes for v2.3", FABLE, 8, "Grouped the changes into Added, Changed and Fixed, with the user-facing items first, and linked each entry to its pull request."),
    ]
}
