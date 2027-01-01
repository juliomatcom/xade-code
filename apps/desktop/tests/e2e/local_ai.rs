//! Local AI: the Local Models screen, a seeded model in the provider picker, and deleting it. No
//! network and no real server: the hardware is fixed, the repo listing is a fake and the model is
//! a manifest over a dummy file.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;
use xade::icons;
use xade_local::hardware::HardwareInfo;
use xade_local::hf::{GgufFile, GgufVariant};
use xade_local::runtime_manifest::LLAMA_TAG;
use xade_local::server::{PoolOptions, ServerPool};
use xade_local::store::{model_id, InstalledFile, InstalledModel};
use xade_local::{LocalModelStore, LocalProvider};

use crate::support::Xade;

const GIB: u64 = 1024 * 1024 * 1024;
const REPO: &str = "unsloth/Inkling-2-Mini-GGUF";
const NAME: &str = "Inkling-2-Mini (UD-Q4_K_M)";

/// What the fake HuggingFace answers for any repo: a small build, a two-file one and a huge one.
fn variants() -> Vec<GgufVariant> {
    let variant = |id: &str, files: u64, gib: u64| GgufVariant {
        id: id.into(),
        quant: id.into(),
        files: (0..files)
            .map(|i| GgufFile {
                path: format!("{id}-{i}.gguf"),
                size_bytes: gib * GIB / files,
                sha256: None,
                url: String::new(),
            })
            .collect(),
        total_bytes: gib * GIB,
    };
    vec![
        variant("Q4_K_M", 1, 9),
        variant("Q6_K", 2, 12),
        variant("Q8_0", 1, 40),
    ]
}

/// A Local provider over `data/local`: a 48 GB Apple Silicon Mac, a fake repo listing and, with
/// `installed`, OpenCode, the runtime and one model in place.
fn local(data: &Path, installed: bool, pool_binary: Option<&Path>) -> Arc<LocalProvider> {
    let store = Arc::new(LocalModelStore::new(data.join("local")));
    if installed {
        let runtime = store.root().join("runtime").join(LLAMA_TAG);
        std::fs::create_dir_all(&runtime).unwrap();
        std::fs::write(runtime.join("llama-server"), b"x").unwrap();
        std::fs::write(runtime.join("runtime.json"), b"{}").unwrap();
        let (owner, repo) = REPO.split_once('/').unwrap();
        let dir = store.model_dir(owner, repo, "UD-Q4_K_M").unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("model.gguf"), b"gguf").unwrap();
        let model = InstalledModel {
            id: model_id(owner, repo, "UD-Q4_K_M"),
            name: NAME.into(),
            repo: REPO.into(),
            quant: "UD-Q4_K_M".into(),
            files: vec![InstalledFile {
                filename: "model.gguf".into(),
                size_bytes: 4,
                sha256: None,
            }],
            total_bytes: 16_610_544_608,
            context_length: 32768,
            installed_at: 0,
            dir,
        };
        store.write_manifest(&model).unwrap();
    }
    let pool = ServerPool::with_options(
        store.clone(),
        PoolOptions {
            binary: pool_binary.map(Path::to_path_buf),
            startup_timeout: Duration::from_secs(20),
            health_poll: Duration::from_millis(50),
            ..PoolOptions::default()
        },
    );
    let provider = LocalProvider::with_pool(store, pool)
        .with_hardware(HardwareInfo::apple_silicon("Apple M5 Pro", 32 * GIB))
        .with_fetcher(Arc::new(|_, _, _| Ok(variants())));
    // A stand-in for the managed OpenCode: it is never run here.
    Arc::new(if installed {
        provider.with_opencode("/bin/sh".into())
    } else {
        provider
    })
}

fn open_local_models(x: &mut Xade) {
    x.ui.get_by_label(icons::MENU).click();
    x.settle();
    x.ui.get_by_label(xade::i18n::EN.windows.menu_local_models)
        .click();
    x.wait_for("the Local Models screen", |ui| {
        ui.query_by_label(xade::i18n::EN.agents.local_title)
            .is_some()
    });
}

fn has(ui: &Harness<'static, xade::App>, label: &str) -> bool {
    ui.query_by_label(label).is_some()
}

/// The solo button's model picker always offers Local; before anything is installed its entry leads
/// to the Local Models screen, which shows this machine, hides what does not fit until asked,
/// and lists the builds of any repo with split models grouped as one.
#[test]
fn the_local_models_screen_judges_models_by_the_hardware_and_fetches_any_repo() {
    let mut x = Xade::start_with_local(&[], [1280.0, 1100.0], |d| local(d, false, None));
    x.wait_for("the provider picker", picker_shown_in);
    x.ui.get_by_label(xade::i18n::EN.windows.top_solo_menu)
        .click();
    x.settle();
    x.ui.get_by_role_and_label(Role::Button, "Local AI").click();
    x.settle();
    x.ui.get_by_role_and_label(Role::Button, xade::i18n::EN.chat.composer_manage_local)
        .click();
    x.wait_for("the Local Models screen", |ui| {
        ui.query_by_label(xade::i18n::EN.agents.local_title)
            .is_some()
    });
    x.wait_for("the hardware and the curated list", |ui| {
        has(ui, "Apple M5 Pro \u{2022} 22 GB VRAM / 32 GB RAM (Metal)")
            && has(ui, "Devstral Small 2507")
    });
    assert!(!has(&x.ui, "Qwen4 35B A3B Uncensored"), "too large: hidden");

    x.ui.get_by_label(xade::i18n::EN.agents.local_show_too_large)
        .click();
    x.wait_for("the too-large model", |ui| {
        has(ui, "Qwen4 35B A3B Uncensored") && has(ui, xade::i18n::EN.agents.local_fit_too_large)
    });

    // The repo box has no accessible name (its hint is painted); it is the one input left
    // that is not the sidebar's search.
    x.ui.get_all_by_role(egui::accesskit::Role::TextInput)
        .find(|n| n.accesskit_node().label().is_none())
        .expect("the repo box")
        .click();
    x.settle();
    x.type_text("someone/Some-GGUF");
    // The curated rows already carry Recommended pills; the fetched repo adds one more.
    let recommended = |ui: &Harness<'static, xade::App>| {
        ui.query_all_by_label(xade::i18n::EN.agents.local_recommended)
            .count()
    };
    let before = recommended(&x.ui);
    x.ui.get_by_label(xade::i18n::EN.agents.local_fetch).click();
    x.wait_for("the repo's builds", |ui| {
        has(ui, "Some-GGUF (Q4_K_M)")
            && has(ui, "Some-GGUF (Q6_K)")
            && has(ui, "Some-GGUF (Q8_0)")
            && ui.query_by_label_contains("2 files").is_some()
            && recommended(ui) == before + 1
    });
}

/// An installed model makes Local a provider in the picker; Delete (with its confirmation)
/// removes the files and Local leaves the picker again.
#[test]
fn an_installed_model_makes_local_a_provider_and_deleting_it_takes_it_away() {
    let mut x = Xade::start_with_local(&[], [1280.0, 1100.0], |d| local(d, true, None));
    x.wait_for("Local in the provider picker", picker_shown_in);
    let dir = {
        let local = x.local.clone().unwrap();
        local
            .store()
            .find_installed(&model_id("unsloth", "Inkling-2-Mini-GGUF", "UD-Q4_K_M"))
            .unwrap()
            .dir
    };
    assert!(dir.exists());

    open_local_models(&mut x);
    // Installed models have their own tab, which counts them.
    x.wait_for("the installed count", |ui| has(ui, "Installed (1)"));
    x.ui.get_by_label("Installed (1)").click();
    x.wait_for("the installed model", |ui| {
        has(ui, NAME) && has(ui, xade::i18n::EN.agents.local_new_chat)
    });
    x.ui.get_by_label(xade::i18n::EN.agents.local_delete)
        .click();
    x.settle();
    x.ui.get_by_label(xade::i18n::EN.agents.local_confirm)
        .click();
    x.wait_for("the model gone from the list", |ui| {
        has(ui, xade::i18n::EN.agents.local_nothing_installed)
    });
    assert!(!dir.exists(), "the files are deleted");
    x.ui.get_by_label(xade::i18n::EN.app.dialog_close).click();
    x.wait_for("Local no longer selectable", |ui| {
        !ui.state()
            .selectable_providers()
            .contains(&xade_core::ProviderId::Local)
    });
}

fn picker_shown_in(ui: &Harness<'static, xade::App>) -> bool {
    has(ui, xade::i18n::EN.windows.top_solo_menu)
}

/// A model a session is loading cannot be deleted: the screen says so and the files stay.
#[cfg(unix)]
#[test]
fn a_model_in_use_cannot_be_deleted() {
    let tmp = std::env::temp_dir().join(format!("xade-hang-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&tmp).unwrap();
    // Never write an executable at test time ("text file busy"): link the committed stub.
    let hang = tmp.join("llama-server");
    std::os::unix::fs::symlink(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/e2e/hang_server.sh"),
        &hang,
    )
    .unwrap();
    let mut x = Xade::start_with_local(&[], [1280.0, 1100.0], move |d| local(d, true, Some(&hang)));
    let provider = x.local.clone().unwrap();
    let id = model_id("unsloth", "Inkling-2-Mini-GGUF", "UD-Q4_K_M");
    let model = provider.store().find_installed(&id).unwrap();
    // A session asking for the model: it loads, and never gets healthy.
    let pool = provider.pool().clone();
    let loading = {
        let model = model.clone();
        x.rt().spawn(async move {
            let _ = pool.acquire(&model).await;
        })
    };
    x.wait_until("the model to be claimed", |_| {
        provider.pool().has_active_lease(&id)
    });

    open_local_models(&mut x);
    x.wait_for("the installed count", |ui| has(ui, "Installed (1)"));
    x.ui.get_by_label("Installed (1)").click();
    x.wait_for("the installed model", |ui| has(ui, NAME));
    x.ui.get_by_label(xade::i18n::EN.agents.local_delete)
        .click();
    x.settle();
    x.ui.get_by_label(xade::i18n::EN.agents.local_confirm)
        .click();
    x.wait_for("the refusal", |ui| {
        ui.query_by_label_contains("is in use by a session")
            .is_some()
    });
    assert!(model.dir.exists(), "nothing was deleted");
    assert!(has(&x.ui, NAME), "the model is still listed");

    x.ui.get_by_label("Dismiss").click();
    x.settle();
    assert!(x
        .ui
        .query_by_label_contains("is in use by a session")
        .is_none());
    // Stopping the load frees the model.
    loading.abort();
    x.wait_until("the claim to end", |_| {
        !provider.pool().has_active_lease(&id)
    });
}
