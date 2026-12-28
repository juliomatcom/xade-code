//! The desktop behind the website's "Run anywhere" slide: one Claude session with a finished turn
//! and a command waiting for approval. The slide's phone (`site/src/RemoteSlide.tsx`) repeats its
//! text, so change both together.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::{Key, Modifiers};
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use xade::icons;
use xade_core::{AgentProvider, ProviderEvent, ProviderId};

use crate::provider::{DemoProvider, Stage, FABLE};
use crate::stage::{Camera, FPS, SCALE};
use crate::story::{isolate, shop};
use crate::voice::Mic;

/// Small, so the text stays readable beside the phone.
const SIZE: [f32; 2] = [1200.0, 760.0];

const PROMPT: &str = "Fix checkout tax on EU promo codes";

const BEFORE: &str = r#"    let order = Order::from(cart);
    payments::charge(&order).await?;
"#;

const AFTER: &str = r#"    let mut order = Order::from(cart);
    order.apply_discount();
    order.add_vat();
    payments::charge(&order).await?;
"#;

pub fn record(out: &Path) {
    std::fs::create_dir_all(out).unwrap();
    isolate();
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("demo-remote");
    let _ = std::fs::remove_dir_all(&root);
    let data = root.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let root = std::fs::canonicalize(root).unwrap();
    let shop = shop(&root);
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
        computer: false,
    })];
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
        .wgpu()
        .build_eframe(|cc| launch.into_app(cc, Some(workspace)));
    let mut cam = Camera::new(ui, stage, shop, mic);

    cam.run_until_ui("the workspace's session window", |c| {
        c.ui.query_by_label(&icons::with(icons::AUTO, "Auto: OFF"))
            .is_some()
    });
    cam.run(30);
    cam.ui
        .get_by_role(egui::accesskit::Role::MultilineTextInput)
        .click();
    cam.run(3);

    cam.type_text(PROMPT, 200);
    cam.press(Modifiers::COMMAND, Key::Enter);
    cam.await_prompt(FABLE, 1);
    let t = cam.now();
    let t = cam.patch(t + 2, FABLE, "src/routes/checkout.rs", BEFORE, AFTER, 6);
    let t = cam.shell(t + 2, FABLE, "cargo test", "test result: ok. 42 passed", 6);
    let t = cam.shell(t + 2, FABLE, "cargo clippy", "Finished", 6);
    let report = "Fixed: the discount now applies before VAT.\n\n```checks\n\
        pass | Tests | 42 passed | cargo test\n\
        pass | Clippy | No warnings | cargo clippy\n```";
    let t = cam.say(t, FABLE, report, None);
    let end = cam.done(t + 2, FABLE, 24_000);
    cam.run_until(end + FPS);

    cam.type_text("Push it", 200);
    cam.press(Modifiers::COMMAND, Key::Enter);
    cam.await_prompt(FABLE, 2);
    let input = serde_json::json!({ "command": "git push origin main" }).to_string();
    let t = cam.now();
    let id = cam.tool_start(t + 2, FABLE, "Bash", input.clone());
    cam.run(6);
    cam.stage.emit(
        FABLE,
        ProviderEvent::PermissionRequest {
            request_id: "push".into(),
            tool_use_id: id,
            tool_name: "Bash".into(),
            input_json: input,
        },
    );
    cam.ui.remove_cursor();
    cam.run(2 * FPS);
    cam.still(&out.join("remote.png"));
    drop(cam);
    let _ = std::fs::remove_dir_all(&root);
}
