//! The carousel's Usage screenshot: the window's Overview over three months of made-up history.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use rusqlite::{params, Connection};
use time::{Duration, OffsetDateTime};
use xade::icons;
use xade_core::{AgentProvider, ProviderId};
use xade_store::StoreWriter;

use crate::provider::{DemoProvider, Stage};
use crate::stage::{Camera, FPS};
use crate::story::{isolate, shop};
use crate::voice::Mic;

/// The carousel's shape, small enough to read and tall enough for the whole Overview.
const SIZE: [f32; 2] = [1600.0, 875.0];
const SCALE: f32 = 2.0;
const DAYS: i64 = 90;
const PROJECTS: [&str; 5] = [
    "acme-store",
    "billing-api",
    "mobile-app",
    "design-system",
    "search-service",
];

/// A CLI's part: its usual model, prompts on a busy day, and per prompt its input, output, cache
/// reads and cost. Only Claude reports a cost.
struct Habit(
    ProviderId,
    &'static str,
    &'static str,
    u64,
    [u64; 3],
    Option<f64>,
);

const HABITS: [Habit; 5] = [
    Habit(
        ProviderId::Claude,
        "claude",
        "claude-opus-5-6",
        22,
        [14_000, 3_600, 610_000],
        Some(0.46),
    ),
    Habit(
        ProviderId::Codex,
        "codex",
        "gpt-5.5-codex",
        12,
        [17_000, 2_900, 240_000],
        None,
    ),
    Habit(
        ProviderId::Antigravity,
        "antigravity",
        "gemini-4-neon",
        10,
        [19_000, 2_700, 210_000],
        None,
    ),
    Habit(
        ProviderId::OpenCode,
        "opencode",
        "deepseek-v4-flash",
        6,
        [15_000, 2_200, 90_000],
        None,
    ),
    Habit(
        ProviderId::Grok,
        "grok",
        "grok-4.7",
        4,
        [12_000, 2_400, 70_000],
        None,
    ),
];

/// Fills the store with a session per CLI and project, and their turns and prompts.
fn history(db: &Path, root: &Path) {
    drop(StoreWriter::spawn(db).expect("a new store"));
    let mut conn = Connection::open(db).unwrap();
    let tx = conn.transaction().unwrap();
    for (w, project) in PROJECTS.iter().enumerate() {
        let dir = root.join(project);
        std::fs::create_dir_all(&dir).unwrap();
        tx.execute(
            "INSERT INTO workspaces (id, root_path, display_name, last_opened_at)
             VALUES (?1, ?2, ?3, strftime('%Y-%m-%dT%H:%M:%SZ', 'now', ?4))",
            params![
                id(1, w, 0),
                dir.to_string_lossy(),
                project,
                format!("-{w} hours")
            ],
        )
        .unwrap();
        for (h, Habit(_, provider, model, ..)) in HABITS.iter().enumerate() {
            tx.execute(
                "INSERT INTO sessions (id, workspace_id, provider_id, title, model_id, effort,
                    created_at, updated_at)
                 VALUES (?1, ?2, ?3, 'Session', ?4, 'high',
                    strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-200 days'),
                    strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))",
                params![id(2, w, h), id(1, w, 0), provider, model],
            )
            .unwrap();
        }
    }
    let today = OffsetDateTime::now_utc().date();
    let mut seq = 0usize;
    for ago in 0..DAYS {
        let weekend = (today - Duration::days(ago)).weekday().number_from_monday() > 5;
        for (h, Habit(_, provider, model, busy, [input, output, cached], cost)) in
            HABITS.iter().enumerate()
        {
            // Uneven, but the same on every run.
            let noise = (ago as usize * 37 + h * 53 + ago as usize * ago as usize * 7) % 100;
            let prompts = *busy as usize * (35 + noise) / if weekend { 450 } else { 100 };
            for n in 0..prompts {
                seq += 1;
                // The first project gets the most, the last the least.
                let w = [0, 0, 0, 1, 1, 2, 2, 3, 0, 1, 4][(seq * 5 + h) % 11];
                let size = 60 + (seq * 29) % 90;
                let part = |n: u64| n * size as u64 / 100;
                let at = format!("+{} minutes", 8 * 60 + (n * 47 + h * 31) % (10 * 60));
                let day = format!("-{ago} days");
                tx.execute(
                    "INSERT INTO messages (id, session_id, seq, role, content_text, created_at)
                     VALUES (?1, ?2, ?3, 'user', '',
                        strftime('%Y-%m-%dT%H:%M:%SZ', 'now', 'start of day', ?4, ?5))",
                    params![id(3, seq, 0), id(2, w, h), seq as i64, day, at],
                )
                .unwrap();
                tx.execute(
                    "INSERT INTO turn_usage (session_id, workspace_id, provider_id, model_id,
                        input_tokens, output_tokens, cache_read_tokens, cost_usd, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
                        strftime('%Y-%m-%dT%H:%M:%SZ', 'now', 'start of day', ?9, ?10))",
                    params![
                        id(2, w, h),
                        id(1, w, 0),
                        provider,
                        model,
                        part(*input) as i64,
                        part(*output) as i64,
                        part(*cached) as i64,
                        cost.map(|c| c * size as f64 / 100.0),
                        day,
                        at,
                    ],
                )
                .unwrap();
            }
        }
    }
    tx.commit().unwrap();
}

fn id(kind: usize, a: usize, b: usize) -> String {
    format!("{kind:08x}-0000-4000-8000-{a:08x}{b:04x}")
}

pub fn record(out: &Path) {
    std::fs::create_dir_all(out).unwrap();
    isolate();
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("demo-usage");
    let _ = std::fs::remove_dir_all(&root);
    let data = root.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let root = std::fs::canonicalize(root).unwrap();
    let shop = shop(&root);
    history(&data.join("workspace.db"), &root);
    // Otherwise the settings pass for an older version's and the release notes open.
    std::fs::write(
        data.join("ui_state.json"),
        r#"{"appearance": 2, "seen_version": "999.0.0"}"#,
    )
    .unwrap();

    let stage = Arc::new(Stage::default());
    let providers: Vec<Arc<dyn AgentProvider>> = HABITS
        .iter()
        .map(|Habit(id, ..)| {
            Arc::new(DemoProvider {
                id: *id,
                stage: stage.clone(),
                history: Vec::new(),
                computer: false,
            }) as Arc<dyn AgentProvider>
        })
        .collect();
    let (_rt, mut launch) = xade::backend_with(&data, providers).expect("backend");
    let mic = Mic::default();
    launch.voice = Some(mic.fakes());
    let workspace = shop.clone();
    let ui = Harness::builder()
        .with_size(SIZE)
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
    cam.click(icons::MENU);
    cam.run(5);
    cam.click(&icons::with(icons::USAGE, "Usage"));
    cam.run_until_ui("the figures", |c| {
        c.ui.query_by_label("How these numbers are calculated")
            .is_some()
    });
    cam.run(FPS);
    cam.still(&out.join("usage.png"));
    drop(cam);
    let _ = std::fs::remove_dir_all(&root);
}
