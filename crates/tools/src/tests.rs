use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::{
    check_paths, cli, format_file, format_markdown, is_supported_file, CheckRun, Diagnostic,
    ToolsError, MAX_FILE_BYTES, MAX_PATHS,
};

static SHELL_ENV_LOCK: Mutex<()> = Mutex::new(());

fn mcp_request(id: u64, method: &str, params: serde_json::Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
}

fn mcp_check(id: u64, arguments: serde_json::Value) -> String {
    mcp_request(
        id,
        "tools/call",
        json!({"name": xade_core::CHECK_TOOL_NAME, "arguments": arguments}),
    )
}

fn run_mcp_cli(args: &[OsString], input: &str, deadline: Duration) -> (i32, String, String) {
    let mut reader: &[u8] = input.as_bytes();
    let mut output = Vec::new();
    let mut errors = Vec::new();
    let code = crate::mcp::run_cli(args, &mut reader, &mut output, &mut errors, deadline);
    (
        code,
        String::from_utf8(output).expect("mcp stdout utf8"),
        String::from_utf8(errors).expect("mcp stderr utf8"),
    )
}

fn mcp_run(root: &Path, input: &str, deadline: Duration) -> (i32, Vec<serde_json::Value>, String) {
    let args = vec![OsString::from(root)];
    let (code, stdout, stderr) = run_mcp_cli(&args, input, deadline);
    let replies = stdout
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("json-rpc line"))
        .collect();
    (code, replies, stderr)
}

fn tool_text(reply: &serde_json::Value) -> (&str, bool) {
    let result = &reply["result"];
    let text = result["content"][0]["text"].as_str().expect("text content");
    let is_error = result["isError"].as_bool().expect("isError boolean");
    (text, is_error)
}

fn fixture_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")
}

fn check_fixture(paths: &[&str]) -> CheckRun {
    let root = fixture_root();
    let paths: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
    check_paths(&root, &paths)
}

fn os_args(values: &[&str]) -> Vec<OsString> {
    values.iter().map(OsString::from).collect()
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("xade-tools-test-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn write(&self, relative: &str, content: &str) -> PathBuf {
        self.write_bytes(relative, content.as_bytes())
    }

    fn write_bytes(&self, relative: &str, content: &[u8]) -> PathBuf {
        let path = self.path.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent dir");
        }
        std::fs::write(&path, content).expect("write temp file");
        path
    }

    fn mkdir(&self, relative: &str) -> PathBuf {
        let path = self.path.join(relative);
        std::fs::create_dir_all(&path).expect("create temp dir");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn assert_no_check_sentinel(result: &cli::CliResult) {
    assert!(
        !result.stdout.contains("xade-check:") && !result.stderr.contains("xade-check:"),
        "fmt printed a check sentinel: stdout={:?} stderr={:?}",
        result.stdout,
        result.stderr
    );
}

#[test]
fn shared_constants_are_stable() {
    assert_eq!(xade_core::TOOLS_MCP_SERVER_NAME, "xade_tools");
    assert_eq!(xade_core::CHECK_TOOL_NAME, "xade_check");
    assert_eq!(xade_core::MCP_TOOLS_FLAG, "--mcp-tools");
    assert_eq!(
        xade_core::tools::TOOLS_MCP_SERVER_NAME,
        xade_core::TOOLS_MCP_SERVER_NAME
    );
    assert_eq!(
        xade_core::check_tool_names(),
        [
            "mcp__xade_tools__xade_check".to_string(),
            "xade_tools_xade_check".to_string(),
            "xade_tools-xade_check".to_string(),
        ]
    );
    for name in xade_core::check_tool_names() {
        assert!(xade_core::is_check_tool(&name), "{name}");
    }
    assert!(!xade_core::is_check_tool("mcp__other__xade_check"));
    assert!(!xade_core::is_check_tool("xade_tools_xade_check_extra"));
    assert_eq!(
        xade_core::check_command(&["my file.md".into(), "it's.md".into()]),
        "xade check 'my file.md' 'it'\\''s.md'"
    );
}

#[test]
fn clean_markdown_files_pass() {
    let run = check_fixture(&["README.md", "docs/valid.md", "docs/valid-links.md"]);
    assert_eq!(run.files, 3);
    assert_eq!(run.issues, 0);
    assert_eq!(run.exit_code(), 0);
    assert_eq!(run.sentinel(), "xade-check: ok files=3");
    assert_eq!(
        run.render(),
        "Report as: xade check README.md docs/valid.md docs/valid-links.md\n\
         xade-check: ok files=3\n"
    );
}

#[test]
fn frontmatter_is_checked_only_with_a_closing_delimiter() {
    let lone = check_fixture(&["docs/lone-rule.md"]);
    assert_eq!(lone.exit_code(), 0, "{:?}", lone.diagnostics);

    let broken = check_fixture(&["docs/broken-frontmatter.md"]);
    assert_eq!(broken.exit_code(), 1);
    assert_eq!(broken.diagnostics.len(), 1);
    let diagnostic = &broken.diagnostics[0];
    assert_eq!(diagnostic.path, "docs/broken-frontmatter.md");
    assert_eq!(diagnostic.line, 2);
    assert!(
        diagnostic.message.contains("YAML syntax error"),
        "{:?}",
        diagnostic
    );
    assert_eq!(broken.sentinel(), "xade-check: failed files=1 issues=1");
}

#[test]
fn local_links_skip_schemes_absolute_and_code() {
    let valid = check_fixture(&["docs/valid-links.md"]);
    assert_eq!(valid.exit_code(), 0, "{:?}", valid.diagnostics);

    let broken = check_fixture(&["docs/broken-links.md"]);
    assert_eq!(broken.exit_code(), 1);
    assert_eq!(broken.issues, 2, "both the link and the image are checked");
    assert_eq!(broken.diagnostics.len(), 2);
    let diagnostic = &broken.diagnostics[0];
    assert_eq!(diagnostic.line, 4);
    assert_eq!(diagnostic.message, "broken local link: missing.md");
    let image = &broken.diagnostics[1];
    assert_eq!(image.line, 6);
    assert_eq!(image.message, "broken local link: missing.png");
    assert!(broken
        .render()
        .contains("docs/broken-links.md:4:3: broken local link: missing.md\n"));
}

#[test]
fn footnotes_are_not_treated_as_broken_links() {
    let run = check_fixture(&["docs/valid-links.md"]);
    assert_eq!(run.exit_code(), 0, "{:?}", run.diagnostics);
}

#[test]
fn local_links_decode_and_stay_inside_root() {
    let dir = TempDir::new();
    dir.write("docs/target name.md", "# Target\n");
    dir.write(
        "docs/page.md",
        "[encoded](target%20name.md)\n\
         [query](target%20name.md?x=1#part)\n\
         [outside](../../outside.md)\n\
         [outside deep](sub/../../../outside.md)\n\
         [anchor](#part)\n",
    );
    let run = check_paths(dir.path(), &[PathBuf::from("docs/page.md")]);
    assert_eq!(run.exit_code(), 0, "{:?}", run.diagnostics);

    dir.write("docs/missing.md", "[gone](missing%20file.md)\n");
    let run = check_paths(dir.path(), &[PathBuf::from("docs/missing.md")]);
    assert_eq!(run.exit_code(), 1);
    assert_eq!(run.diagnostics.len(), 1);
    assert_eq!(
        run.diagnostics[0].message,
        "broken local link: missing file.md"
    );

    #[cfg(unix)]
    {
        let outside = TempDir::new();
        let external = outside.write("secret.md", "# Outside\n");
        std::os::unix::fs::symlink(&external, dir.path().join("docs/link.md"))
            .expect("symlink outside root");
        dir.write("docs/symlink-page.md", "[escape](link.md)\n");
        let run = check_paths(dir.path(), &[PathBuf::from("docs/symlink-page.md")]);
        assert_eq!(run.exit_code(), 0, "{:?}", run.diagnostics);
    }
}

#[test]
fn yaml_rust_checks_syntax_duplicates_merges_and_aliases() {
    let valid = check_fixture(&["yaml-valid.yml"]);
    assert_eq!(valid.exit_code(), 0, "{:?}", valid.diagnostics);

    let duplicate = check_fixture(&["yaml-duplicate.yml"]);
    assert_eq!(duplicate.exit_code(), 1);
    assert_eq!(duplicate.diagnostics[0].line, 2);
    assert_eq!(duplicate.diagnostics[0].column, 1);
    assert!(
        duplicate.diagnostics[0]
            .message
            .contains("duplicate mapping key 'a'"),
        "{:?}",
        duplicate.diagnostics
    );

    let broken = check_fixture(&["yaml-broken.yml"]);
    assert_eq!(broken.exit_code(), 1);
    assert!(
        broken.diagnostics[0].message.contains("YAML syntax error"),
        "{:?}",
        broken.diagnostics
    );

    let bomb = check_fixture(&["yaml-alias-bomb.yml"]);
    assert_eq!(bomb.exit_code(), 1);
    assert!(
        bomb.diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("alias expansion")),
        "{:?}",
        bomb.diagnostics
    );

    let dir = TempDir::new();
    dir.write("unknown-alias.yml", "a: *missing\n");
    let run = check_paths(dir.path(), &[PathBuf::from("unknown-alias.yml")]);
    assert_eq!(run.exit_code(), 1, "{:?}", run.diagnostics);
}

#[test]
fn valid_workflows_and_case_insensitive_expressions_pass() {
    let valid = check_fixture(&[
        ".github/workflows/valid.yml",
        ".github/workflows/case-insensitive.yml",
        ".github/workflows/anchors.yml",
    ]);
    assert_eq!(valid.exit_code(), 0, "{:?}", valid.diagnostics);
}

#[test]
fn workflow_rules_report_expected_errors() {
    let cases = [
        ("missing-on.yml", "missing top-level 'on'"),
        ("missing-jobs.yml", "missing top-level 'jobs'"),
        ("job-missing-runs-on.yml", "'runs-on' or 'uses'"),
        ("step-both.yml", "both 'run' and 'uses'"),
        ("step-neither.yml", "either 'run' or 'uses'"),
        ("needs-unknown.yml", "unknown job 'missing'"),
        ("needs-cycle.yml", "dependency cycle"),
        ("bad-expression.yml", "invalid expression"),
        ("unclosed-expression.yml", "unclosed expression"),
        ("duplicate-keys.yml", "duplicate mapping key 'runs-on'"),
        ("alias-bomb.yml", "alias expansion"),
        (
            "merge-keys.yml",
            "merge keys are not supported by GitHub Actions",
        ),
    ];
    for (name, expected) in cases {
        let path = format!(".github/workflows/{name}");
        let run = check_fixture(&[&path]);
        assert_eq!(run.exit_code(), 1, "{name}: {:?}", run.diagnostics);
        assert!(
            run.diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message.contains(expected)),
            "{name}: expected {expected:?} in {:?}",
            run.diagnostics
        );
    }
}

#[test]
fn workflow_detection_is_path_specific() {
    let dir = TempDir::new();
    let content = "on: push\nname: No jobs\n";
    dir.write("plain.yml", content);
    let run = check_paths(dir.path(), &[PathBuf::from("plain.yml")]);
    assert_eq!(run.exit_code(), 0, "{:?}", run.diagnostics);

    dir.write(".github/workflows/ci.yml", content);
    let run = check_paths(dir.path(), &[PathBuf::from(".github/workflows/ci.yml")]);
    assert_eq!(run.exit_code(), 1);
    assert!(
        run.diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("missing top-level 'jobs'")),
        "{:?}",
        run.diagnostics
    );

    dir.write(
        ".github/workflows/ci.yaml",
        "on: push\njobs:\n  a:\n    runs-on: x\n    steps:\n      - run: echo hi\n",
    );
    let run = check_paths(dir.path(), &[PathBuf::from(".github/workflows/ci.yaml")]);
    assert_eq!(run.exit_code(), 0, "{:?}", run.diagnostics);
}

#[test]
fn json_strict_and_jsonc_rules() {
    let valid = check_fixture(&[
        "config/valid.json",
        "config/tsconfig.json",
        "config/jsconfig.app.json",
        "config/devcontainer.json",
        "config/.eslintrc.json",
        "config/.vscode/settings.json",
        "config/valid.jsonc",
    ]);
    assert_eq!(valid.exit_code(), 0, "{:?}", valid.diagnostics);

    for (name, needle) in [
        ("config/broken.json", "Trailing"),
        ("config/broken-comment.json", "Comments"),
        ("config/broken.jsonc", ""),
    ] {
        let run = check_fixture(&[name]);
        assert_eq!(run.exit_code(), 1, "{name}: {:?}", run.diagnostics);
        assert_eq!(run.diagnostics.len(), 1, "{name}: {:?}", run.diagnostics);
        assert!(
            run.diagnostics[0].message.contains(needle),
            "{name}: {:?}",
            run.diagnostics
        );
        assert!(run.diagnostics[0].line >= 1 && run.diagnostics[0].column >= 1);
    }
}

#[test]
fn toml_rules() {
    let valid = check_fixture(&["config/valid.toml"]);
    assert_eq!(valid.exit_code(), 0, "{:?}", valid.diagnostics);

    let broken = check_fixture(&["config/broken.toml"]);
    assert_eq!(broken.exit_code(), 1);
    assert!(broken.diagnostics[0].line >= 1);

    let duplicate = check_fixture(&["config/duplicate.toml"]);
    assert_eq!(duplicate.exit_code(), 1);
    assert!(
        duplicate.diagnostics[0]
            .message
            .to_ascii_lowercase()
            .contains("duplicate"),
        "{:?}",
        duplicate.diagnostics
    );
}

#[test]
fn shell_rules_and_absolute_paths() {
    let _guard = SHELL_ENV_LOCK.lock().expect("shell env lock");
    let valid = check_fixture(&["scripts/valid.sh"]);
    assert_eq!(valid.exit_code(), 0, "{:?}", valid.diagnostics);

    let broken = check_fixture(&["scripts/broken.sh"]);
    assert_eq!(broken.exit_code(), 1);
    assert!(broken.diagnostics[0].line >= 1);
    assert!(
        broken.diagnostics[0]
            .message
            .to_ascii_lowercase()
            .contains("error")
            || broken.diagnostics[0]
                .message
                .to_ascii_lowercase()
                .contains("unexpected"),
        "{:?}",
        broken.diagnostics
    );

    let shebang = check_fixture(&["scripts/broken-script"]);
    assert_eq!(shebang.exit_code(), 1, "{:?}", shebang.diagnostics);

    let python = check_fixture(&["scripts/python-script"]);
    assert_eq!(python.exit_code(), 2);
    assert!(python.sentinel().starts_with("xade-check: error "));

    let dir = TempDir::new();
    dir.write("-dash.sh", "#!/bin/sh\necho ok\n");
    let run = check_paths(dir.path(), &[PathBuf::from("-dash.sh")]);
    assert_eq!(run.exit_code(), 0, "{:?}", run.diagnostics);
    let broken_dash = dir.write("-broken.sh", "#!/bin/sh\nif true; then\n  echo no\n");
    let run = check_paths(dir.path(), &[PathBuf::from("-broken.sh")]);
    assert_eq!(run.exit_code(), 1, "{:?}", run.diagnostics);
    let _ = broken_dash;

    dir.write("env-sh", "#!/usr/bin/env sh\nif true; then\n  echo no\n");
    let run = check_paths(dir.path(), &[PathBuf::from("env-sh")]);
    assert_eq!(run.exit_code(), 1, "{:?}", run.diagnostics);
}

#[test]
fn shell_check_strips_bash_env_and_reports_a_missing_shell() {
    let _guard = SHELL_ENV_LOCK.lock().expect("shell env lock");
    let dir = TempDir::new();
    dir.write("valid-bash.sh", "#!/bin/bash\necho ok\n");
    let bad_env = dir.write("bad-env.sh", "if true then\n");
    let previous_bash_env = std::env::var_os("BASH_ENV");
    let previous_env = std::env::var_os("ENV");
    std::env::set_var("BASH_ENV", &bad_env);
    std::env::set_var("ENV", &bad_env);
    let run = check_paths(dir.path(), &[PathBuf::from("valid-bash.sh")]);
    match previous_bash_env {
        Some(value) => std::env::set_var("BASH_ENV", value),
        None => std::env::remove_var("BASH_ENV"),
    }
    match previous_env {
        Some(value) => std::env::set_var("ENV", value),
        None => std::env::remove_var("ENV"),
    }
    assert_eq!(run.exit_code(), 0, "{:?}", run.diagnostics);

    #[cfg(not(windows))]
    {
        let previous_path = std::env::var_os("PATH");
        std::env::set_var("PATH", "");
        let missing = check_paths(dir.path(), &[PathBuf::from("valid-bash.sh")]);
        match previous_path {
            Some(value) => std::env::set_var("PATH", value),
            None => std::env::remove_var("PATH"),
        }
        assert_eq!(missing.exit_code(), 2);
        assert_eq!(missing.sentinel(), "xade-check: error bash not found");
    }
}

#[test]
fn missing_unsupported_non_regular_and_oversized_files_are_errors() {
    let dir = TempDir::new();
    dir.write("clean.md", "# Clean\n");
    dir.mkdir("folder.md");
    dir.write("notes.txt", "not checked\n");
    dir.write_bytes("invalid.md", &[0xff, 0xfe]);

    let missing = check_paths(dir.path(), &[PathBuf::from("nope.md")]);
    assert_eq!(missing.exit_code(), 2);
    assert_eq!(
        missing.sentinel(),
        "xade-check: error missing file: nope.md"
    );

    let directory = check_paths(dir.path(), &[PathBuf::from("folder.md")]);
    assert_eq!(directory.exit_code(), 2);
    assert_eq!(
        directory.sentinel(),
        "xade-check: error not a regular file: folder.md"
    );

    let unsupported = check_paths(dir.path(), &[PathBuf::from("notes.txt")]);
    assert_eq!(unsupported.exit_code(), 2);
    assert_eq!(
        unsupported.sentinel(),
        "xade-check: error unsupported file: notes.txt"
    );

    let invalid_utf8 = check_paths(dir.path(), &[PathBuf::from("invalid.md")]);
    assert_eq!(invalid_utf8.exit_code(), 1);
    assert_eq!(
        invalid_utf8.diagnostics[0].message,
        "file is not valid UTF-8"
    );

    #[cfg(unix)]
    {
        let device = check_paths(dir.path(), &[PathBuf::from("/dev/null")]);
        assert_eq!(device.exit_code(), 2);
        assert!(
            device.sentinel().contains("not a regular file"),
            "{}",
            device.sentinel()
        );
    }

    let large_path = dir.path().join("large.md");
    let large = vec![b'a'; MAX_FILE_BYTES + 1];
    std::fs::write(&large_path, &large).expect("write large file");
    let oversized = check_paths(dir.path(), &[PathBuf::from("large.md")]);
    assert_eq!(oversized.exit_code(), 2);
    assert!(
        oversized.sentinel().contains("file too large"),
        "{}",
        oversized.sentinel()
    );

    let zero = check_paths(dir.path(), &[]);
    assert_eq!(zero.exit_code(), 2);
    assert_eq!(zero.sentinel(), "xade-check: error no paths given");

    let too_many: Vec<PathBuf> = (0..=MAX_PATHS).map(|_| PathBuf::from("clean.md")).collect();
    let over = check_paths(dir.path(), &too_many);
    assert_eq!(over.exit_code(), 2);
    assert!(
        over.sentinel().contains("too many paths"),
        "{}",
        over.sentinel()
    );
}

#[test]
fn supported_files_reuse_classification_and_skip_templates() {
    let dir = TempDir::new();
    dir.write("README.md", "# Readme\n");
    dir.write("plain.yml", "name: app\n");
    dir.write(".github/workflows/ci.yml", "on: push\njobs: {}\n");
    dir.write("helm.yml", "image: {{ .Values.image }}\n");
    dir.write("compose.yaml", "services:\n  x: {}\n");
    dir.write("action.yml", "on: push\nrun: ${{ github.event_name }}\n");
    dir.write("data.json", "{}\n");
    dir.write("config.jsonc", "{ // comment\n}\n");
    dir.write("Cargo.toml", "[package]\nname = \"x\"\n");
    dir.write("script.sh", "echo hi\n");
    dir.write("no-shebang.sh", "echo hi\n");
    dir.write("python.sh", "#!/usr/bin/env python3\nprint('hi')\n");
    dir.write("zsh.sh", "#!/bin/zsh\necho hi\n");
    dir.write("notes.txt", "plain text\n");
    dir.write("tool", "#!/usr/bin/env bash\necho hi\n");
    dir.write("plain-tool", "just text\n");
    dir.write_bytes("binary.md", &[0xff, 0xfe]);
    dir.mkdir("folder.md");
    std::fs::write(dir.path().join("large.md"), vec![b'a'; MAX_FILE_BYTES + 1])
        .expect("write large file");
    dir.write(
        ".github/workflows/template.yml",
        "on: push\njobs:\n  x:\n    steps:\n      - run: echo ${{ github.sha }}\n",
    );

    assert!(is_supported_file(&dir.path().join("README.md")));
    assert!(is_supported_file(&dir.path().join("plain.yml")));
    assert!(is_supported_file(
        &dir.path().join(".github/workflows/ci.yml")
    ));
    assert!(is_supported_file(
        &dir.path().join(".github/workflows/template.yml")
    ));
    assert!(is_supported_file(&dir.path().join("compose.yaml")));
    assert!(!is_supported_file(&dir.path().join("action.yml")));
    assert!(is_supported_file(&dir.path().join("data.json")));
    assert!(is_supported_file(&dir.path().join("config.jsonc")));
    assert!(is_supported_file(&dir.path().join("Cargo.toml")));
    assert!(is_supported_file(&dir.path().join("script.sh")));
    assert!(is_supported_file(&dir.path().join("no-shebang.sh")));
    assert!(is_supported_file(&dir.path().join("tool")));
    assert!(is_supported_file(&dir.path().join("binary.md")));

    assert!(!is_supported_file(&dir.path().join("python.sh")));
    assert!(!is_supported_file(&dir.path().join("zsh.sh")));
    assert!(!is_supported_file(&dir.path().join("helm.yml")));
    assert!(!is_supported_file(&dir.path().join("notes.txt")));
    assert!(!is_supported_file(&dir.path().join("plain-tool")));
    assert!(!is_supported_file(&dir.path().join("folder.md")));
    assert!(!is_supported_file(&dir.path().join("missing.md")));
    assert!(!is_supported_file(&dir.path().join("large.md")));
}

#[test]
fn diagnostics_are_capped_at_fifty_and_the_sentinel_survives() {
    let dir = TempDir::new();
    let mut content = String::new();
    for index in 0..60 {
        content.push_str(&format!("[missing {index}](missing-{index}.md)\n"));
    }
    dir.write("many.md", &content);
    let run = check_paths(dir.path(), &[PathBuf::from("many.md")]);
    assert_eq!(run.exit_code(), 1);
    assert_eq!(run.files, 1);
    assert_eq!(run.issues, 60);
    assert_eq!(run.diagnostics.len(), 50);
    let rendered = run.render();
    let lines: Vec<&str> = rendered.lines().collect();
    assert_eq!(lines.len(), 52, "{rendered}");
    assert_eq!(lines[51], "xade-check: failed files=1 issues=60");
    assert_eq!(lines[50], "Report as: xade check many.md");
    assert!(lines[49].starts_with("many.md:50:1: broken local link: missing-49.md"));
}

#[test]
fn report_line_shell_quotes_paths() {
    let dir = TempDir::new();
    dir.write("my file.md", "[gone](missing.md)\n");
    dir.write("it's.md", "[gone](missing.md)\n");
    let run = check_paths(
        dir.path(),
        &[PathBuf::from("my file.md"), PathBuf::from("it's.md")],
    );
    assert_eq!(run.exit_code(), 1);
    let rendered = run.render();
    assert!(
        rendered.contains("Report as: xade check 'my file.md' 'it'\\''s.md'\n"),
        "{rendered}"
    );
}

#[test]
fn check_cli_exit_codes_and_output() {
    let dir = TempDir::new();
    dir.write("clean.md", "# Clean\n");
    dir.write("broken.md", "[gone](missing.md)\n");

    let clean = cli::check(dir.path(), &os_args(&["clean.md"]));
    assert_eq!(clean.code, 0);
    assert_eq!(
        clean.stdout,
        "Report as: xade check clean.md\nxade-check: ok files=1\n"
    );
    assert!(clean.stderr.is_empty());

    let broken = cli::check(dir.path(), &os_args(&["clean.md", "broken.md"]));
    assert_eq!(broken.code, 1);
    assert!(broken
        .stdout
        .contains("Report as: xade check clean.md broken.md\n"));
    assert!(broken
        .stdout
        .ends_with("xade-check: failed files=2 issues=1\n"));
    assert!(broken.stderr.is_empty());

    let empty = cli::check(dir.path(), &[]);
    assert_eq!(empty.code, 2);
    assert_eq!(empty.stdout, "xade-check: error no paths given\n");

    let missing = cli::check(dir.path(), &os_args(&["miss.md"]));
    assert_eq!(missing.code, 2);
    assert!(missing.stdout.starts_with("xade-check: error "));

    let help = cli::check(dir.path(), &os_args(&["--help"]));
    assert_eq!(help.code, 0);
    assert!(help.stdout.contains("Usage: xade check"));
    assert!(help.stdout.contains("./check"));
    assert!(!help.stdout.contains("xade-check:"));

    let unknown = cli::check(dir.path(), &os_args(&["--nope"]));
    assert_eq!(unknown.code, 2);
    assert_eq!(
        unknown.stdout,
        "xade-check: error unknown option '--nope'\n"
    );

    dir.write("--weird.md", "# Weird\n");
    let treated_as_option = cli::check(dir.path(), &os_args(&["--weird.md"]));
    assert_eq!(treated_as_option.code, 2);
    assert_eq!(
        treated_as_option.stdout,
        "xade-check: error unknown option '--weird.md'\n"
    );
    let after_separator = cli::check(dir.path(), &os_args(&["--", "--weird.md"]));
    assert_eq!(after_separator.code, 0);
    assert_eq!(
        after_separator.stdout,
        "Report as: xade check --weird.md\nxade-check: ok files=1\n"
    );
}

#[test]
fn expressions_are_depth_limited_before_recursion_overflows() {
    let deep_parens = format!("{}true{}", "(".repeat(20_000), ")".repeat(20_000));
    for expression in [
        deep_parens.clone(),
        format!("{}github{}", "github[".repeat(200), "]".repeat(200)),
        format!("{}github.ref{}", "contains(".repeat(200), ")".repeat(200)),
        format!("{}true", "!".repeat(200)),
    ] {
        let error = crate::expr::parse(&expression).expect_err("expression must be rejected");
        assert!(error.contains("expression nested too deeply"), "{error}");
    }
    assert!(crate::expr::parse("CASE(TRUE, 'yes', 'no')").is_ok());

    let dir = TempDir::new();
    let workflow = format!(
        "on: push\njobs:\n  build:\n    runs-on: ubuntu-latest\n    steps:\n      - if: {deep_parens}\n        run: echo hi\n"
    );
    dir.write(".github/workflows/deep.yml", &workflow);
    let run = check_paths(dir.path(), &[PathBuf::from(".github/workflows/deep.yml")]);
    assert_eq!(run.exit_code(), 1);
    assert!(
        run.diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("expression nested too deeply")),
        "{:?}",
        run.diagnostics
    );
}

#[test]
fn control_characters_are_escaped_in_displayed_text() {
    let diagnostic = Diagnostic {
        path: "bad\nxade-check: ok files=1".into(),
        line: 3,
        column: 4,
        message: "message\nsecond".into(),
    };
    let formatted = diagnostic.format();
    assert!(!formatted.contains('\n'), "{formatted:?}");
    assert!(formatted.contains("bad\\nxade-check: ok files=1"));
    assert!(formatted.contains("message\\nsecond"));

    let run = CheckRun {
        files: 0,
        issues: 0,
        diagnostics: Vec::new(),
        error: Some("bad\nxade-check: ok files=1".into()),
        paths: vec!["bad\npath".into()],
    };
    assert!(!run.sentinel().contains('\n'));
    assert_eq!(run.render().lines().count(), 1);
    assert!(run.render().contains("bad\\nxade-check: ok files=1"));

    #[cfg(unix)]
    {
        let dir = TempDir::new();
        let name = "bad\nxade-check: ok files=1.md";
        dir.write(name, "[gone](missing.md)\n");
        let real = check_paths(dir.path(), &[PathBuf::from(name)]);
        assert_eq!(real.exit_code(), 1);
        let rendered = real.render();
        assert_eq!(
            rendered.lines().last(),
            Some("xade-check: failed files=1 issues=1")
        );
        assert_eq!(rendered.lines().count(), 3, "{rendered:?}");
        assert!(rendered.contains("bad\\nxade-check: ok files=1.md"));
        assert!(!rendered.contains("bad\nxade"));
    }
}

#[test]
fn many_links_report_correct_positions() {
    let dir = TempDir::new();
    let root = std::fs::canonicalize(dir.path()).expect("canonical root");
    let abs = root.join("many.md");
    let segment = "[x](missing.md)";
    let count = 5_000usize;
    let text = format!("{}\n{segment}\n", segment.repeat(count));
    let findings = crate::markdown::check(&root, &abs, &text);
    assert_eq!(findings.len(), count + 1);
    assert_eq!((findings[0].line, findings[0].column), (1, 1));
    let last_on_line = &findings[count - 1];
    assert_eq!(last_on_line.line, 1);
    assert_eq!(last_on_line.column, 1 + (count - 1) * segment.len());
    assert_eq!((findings[count].line, findings[count].column), (2, 1));
}

#[cfg(unix)]
#[test]
fn symlinked_input_path_still_checks_links() {
    let real = TempDir::new();
    real.write("docs/target.md", "# Target\n");
    real.write("docs/clean.md", "[ok](target.md)\n");
    real.write("docs/page.md", "[ok](target.md) [missing](missing.md)\n");
    let alias_base = TempDir::new();
    let alias = alias_base.path().join("alias");
    std::os::unix::fs::symlink(real.path(), &alias).expect("symlink workspace root");

    let clean = check_paths(real.path(), &[alias.join("docs/clean.md")]);
    assert_eq!(clean.exit_code(), 0, "{:?}", clean.diagnostics);

    let broken = check_paths(real.path(), &[alias.join("docs/page.md")]);
    assert_eq!(broken.exit_code(), 1, "{:?}", broken.diagnostics);
    assert_eq!(broken.diagnostics.len(), 1);
    assert_eq!(
        broken.diagnostics[0].message,
        "broken local link: missing.md"
    );
}

#[test]
fn windows_shell_paths_strip_verbatim_prefix() {
    assert_eq!(
        crate::shell::shell_path_text(r"\\?\C:\Users\me\a b.sh"),
        "C:/Users/me/a b.sh"
    );
    assert_eq!(
        crate::shell::shell_path_text(r"C:\tmp\run.sh"),
        "C:/tmp/run.sh"
    );
    assert_eq!(
        crate::shell::shell_path_text(r"\\?\UNC\server\share\a.sh"),
        "//server/share/a.sh"
    );
}

#[test]
fn json_with_bom_reports_the_byte_order_mark() {
    let dir = TempDir::new();
    dir.write_bytes("bom.json", b"\xef\xbb\xbf{\"a\":1}");
    dir.write_bytes(
        "tsconfig.json",
        b"\xef\xbb\xbf{\n  // comment\n  \"a\": 1,\n}",
    );
    for name in ["bom.json", "tsconfig.json"] {
        let run = check_paths(dir.path(), &[PathBuf::from(name)]);
        assert_eq!(run.exit_code(), 1, "{name}: {:?}", run.diagnostics);
        assert!(
            run.diagnostics[0].message.contains("byte order mark"),
            "{name}: {:?}",
            run.diagnostics
        );
        assert_eq!((run.diagnostics[0].line, run.diagnostics[0].column), (1, 1));
    }
}

#[test]
fn shell_shebangs_other_than_sh_or_bash_are_unsupported() {
    let _guard = SHELL_ENV_LOCK.lock().expect("shell env lock");
    let dir = TempDir::new();
    dir.write("zsh.sh", "#!/bin/zsh\necho ok\n");
    dir.write("fish.sh", "#!/usr/bin/env fish\necho ok\n");
    dir.write("no-shebang.sh", "echo ok\n");
    for name in ["zsh.sh", "fish.sh"] {
        let run = check_paths(dir.path(), &[PathBuf::from(name)]);
        assert_eq!(run.exit_code(), 2, "{name}: {:?}", run.diagnostics);
        assert!(
            run.sentinel().contains("unsupported file"),
            "{name}: {}",
            run.sentinel()
        );
    }
    let plain = check_paths(dir.path(), &[PathBuf::from("no-shebang.sh")]);
    assert_eq!(plain.exit_code(), 0, "{:?}", plain.diagnostics);
}

#[cfg(unix)]
#[test]
fn shell_exit_126_and_127_are_errors() {
    use std::os::unix::fs::PermissionsExt;

    let _guard = SHELL_ENV_LOCK.lock().expect("shell env lock");
    let dir = TempDir::new();
    dir.write("check.sh", "#!/bin/bash\necho ok\n");
    let wrapper = dir.write("bin/bash", "#!/bin/sh\nexit 127\n");
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755))
        .expect("chmod wrapper bash");
    let previous_path = std::env::var_os("PATH");
    let mut search = vec![dir.path().join("bin")];
    if let Some(previous) = &previous_path {
        search.extend(std::env::split_paths(previous));
    }
    let joined = std::env::join_paths(search).expect("join PATH");
    std::env::set_var("PATH", &joined);
    let not_found = check_paths(dir.path(), &[PathBuf::from("check.sh")]);
    std::fs::write(&wrapper, "#!/bin/sh\nexit 126\n").expect("rewrite wrapper");
    let not_executable = check_paths(dir.path(), &[PathBuf::from("check.sh")]);
    match previous_path {
        Some(value) => std::env::set_var("PATH", value),
        None => std::env::remove_var("PATH"),
    }
    assert_eq!(not_found.exit_code(), 2, "{:?}", not_found);
    assert!(not_found.sentinel().contains("shell could not run"));
    assert!(not_found.sentinel().contains("127"));
    assert_eq!(not_executable.exit_code(), 2, "{:?}", not_executable);
    assert!(not_executable.sentinel().contains("shell could not run"));
    assert!(not_executable.sentinel().contains("126"));
}

#[test]
fn format_markdown_changes_text_is_idempotent_and_preserves_crlf() {
    let input = std::fs::read_to_string(fixture_root().join("docs/unformatted.md"))
        .expect("read unformatted fixture");
    let formatted = format_markdown(&input).expect("format markdown");
    assert_ne!(formatted, input);
    assert_eq!(format_markdown(&formatted).expect("refmt"), formatted);
    assert!(!formatted.contains('\r') || formatted.contains("\r\n"));
    assert!(!formatted.replace("\r\n", "").contains('\r'));

    let crlf = input.replace('\n', "\r\n");
    let formatted_crlf = format_markdown(&crlf).expect("format crlf");
    assert_ne!(formatted_crlf, crlf);
    assert!(formatted_crlf.contains("\r\n"));
    assert!(
        !formatted_crlf.replace("\r\n", "").contains('\n'),
        "CRLF file was rewritten to LF: {formatted_crlf:?}"
    );
    assert_eq!(
        format_markdown(&formatted_crlf).expect("refmt crlf"),
        formatted_crlf
    );

    assert_eq!(format_markdown("").expect("empty"), "");
}

#[test]
fn format_file_writes_only_markdown_and_reports_changes() {
    let input =
        std::fs::read_to_string(fixture_root().join("docs/unformatted.md")).expect("read fixture");
    let expected = format_markdown(&input).expect("format markdown");
    let dir = TempDir::new();
    let path = dir.write("doc.md", &input);

    assert!(matches!(format_file(&path), Ok(true)));
    assert_eq!(std::fs::read_to_string(&path).expect("read back"), expected);
    assert!(matches!(format_file(&path), Ok(false)));

    let unsupported = dir.write("notes.txt", "text");
    assert!(matches!(
        format_file(&unsupported),
        Err(ToolsError::Unsupported(_))
    ));
    assert!(matches!(
        format_file(&dir.path().join("missing.md")),
        Err(ToolsError::Missing(_))
    ));
    let folder = dir.mkdir("folder.md");
    assert!(matches!(
        format_file(&folder),
        Err(ToolsError::NotRegularFile(_))
    ));
    let invalid = dir.write_bytes("bad.md", &[0xff, 0xfe]);
    assert!(matches!(format_file(&invalid), Err(ToolsError::NotUtf8(_))));
}

#[test]
fn fmt_cli_exit_codes_and_never_prints_check_sentinel() {
    let input =
        std::fs::read_to_string(fixture_root().join("docs/unformatted.md")).expect("read fixture");
    let previous = format_markdown(&input).expect("format markdown");
    let dir = TempDir::new();
    dir.write("docs/unformatted.md", &input);
    dir.write("docs/currently-formatted.md", &previous);
    dir.write("notes.txt", "text");

    let unformatted = cli::fmt(dir.path(), &os_args(&["--check", "docs/unformatted.md"]));
    assert_eq!(unformatted.code, 1);
    assert!(unformatted
        .stdout
        .contains("xade fmt: would reformat docs/unformatted.md"));
    assert_no_check_sentinel(&unformatted);

    let clean = cli::fmt(
        dir.path(),
        &os_args(&["--check", "docs/currently-formatted.md"]),
    );
    assert_eq!(clean.code, 0);
    assert!(clean.stdout.is_empty());
    assert_no_check_sentinel(&clean);

    let write = cli::fmt(dir.path(), &os_args(&["docs/unformatted.md"]));
    assert_eq!(write.code, 0);
    assert!(write.stdout.is_empty());
    assert_no_check_sentinel(&write);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("docs/unformatted.md")).expect("read back"),
        previous
    );

    let after = cli::fmt(dir.path(), &os_args(&["--check", "docs/unformatted.md"]));
    assert_eq!(after.code, 0);
    assert!(after.stdout.is_empty());

    let help = cli::fmt(dir.path(), &os_args(&["--help"]));
    assert_eq!(help.code, 0);
    assert!(help.stdout.contains("Usage: xade fmt"));
    assert!(help.stdout.contains("./fmt"));
    assert_no_check_sentinel(&help);

    dir.write("--weird.md", &input);
    assert_eq!(cli::fmt(dir.path(), &os_args(&["--weird.md"])).code, 2);
    let after_separator = cli::fmt(dir.path(), &os_args(&["--", "--weird.md"]));
    assert_eq!(after_separator.code, 0);
    assert_no_check_sentinel(&after_separator);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("--weird.md")).expect("read --weird"),
        previous
    );

    for args in [
        vec![],
        vec!["--nope"],
        vec!["missing.md"],
        vec!["notes.txt"],
        vec!["--check", "notes.txt"],
    ] {
        let result = cli::fmt(dir.path(), &os_args(&args));
        assert_eq!(result.code, 2, "{args:?}: {result:?}");
        assert_no_check_sentinel(&result);
        assert!(result.stderr.contains("xade fmt: error:"), "{result:?}");
    }

    let too_many: Vec<OsString> = (0..=MAX_PATHS)
        .map(|_| OsString::from("docs/currently-formatted.md"))
        .collect();
    let over = cli::fmt(dir.path(), &too_many);
    assert_eq!(over.code, 2);
    assert_no_check_sentinel(&over);
}

#[test]
fn check_paths_resolves_relative_paths_against_root() {
    let dir = TempDir::new();
    dir.write("docs/target.md", "# Target\n");
    dir.write("docs/page.md", "[target](target.md)\n");
    let run = check_paths(dir.path(), &[PathBuf::from("docs/page.md")]);
    assert_eq!(run.exit_code(), 0, "{:?}", run.diagnostics);
    assert_eq!(run.files, 1);
}

#[test]
fn mcp_protocol_serves_xade_check() {
    let dir = TempDir::new();
    dir.write("docs/clean.md", "# Clean\n");
    dir.write("docs/broken.md", "[gone](missing.md)\n");
    let exe = std::env::current_exe().expect("current exe");
    let expected_description = format!(
        "Check Markdown (frontmatter, local links), YAML, GitHub Actions workflows, JSON, TOML and shell files for errors. Use it after editing such files instead of a one-off script. Paths are relative to the session folder. Report the check with the command the result prints. To format Markdown, run \"{}\" fmt <file>.",
        exe.display()
    );
    let input = [
        mcp_request(1, "initialize", json!({"protocolVersion": "2024-11-05"})),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string(),
        mcp_request(2, "ping", json!({})),
        mcp_request(3, "tools/list", json!({})),
        "not json".to_string(),
        mcp_check(4, json!({"paths": ["docs/clean.md"]})),
        mcp_check(5, json!({"paths": ["docs/broken.md"]})),
        mcp_check(6, json!({"paths": ["missing.md"]})),
        mcp_request(7, "resources/list", json!({})),
        mcp_request(8, "tools/call", json!({"name": "other", "arguments": {}})),
    ]
    .join("\n");
    let (code, replies, stderr) = mcp_run(dir.path(), &input, crate::mcp::DEFAULT_DEADLINE);
    assert_eq!(code, 0);
    assert!(stderr.is_empty(), "{stderr:?}");
    let ids: Vec<u64> = replies
        .iter()
        .map(|reply| reply["id"].as_u64().expect("id"))
        .collect();
    assert_eq!(ids, [1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(replies[0]["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(replies[0]["result"]["capabilities"]["tools"], json!({}));
    assert_eq!(replies[0]["result"]["serverInfo"]["name"], "xade_tools");
    assert_eq!(
        replies[0]["result"]["serverInfo"]["version"],
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(
        replies[0]["result"]["instructions"],
        "After editing Markdown, YAML, GitHub Actions workflow, JSON, TOML or shell files, run xade_check on them: for those files it is the smallest relevant check, so do not run test suites or one-off scripts for them. If code changed too, also run the tests that cover it. Run xade_check last, after any command that can rewrite files or lockfiles. Skip xade_check while Xade checks are off."
    );
    assert_eq!(replies[1]["result"], json!({}));

    let tools = replies[2]["result"]["tools"].as_array().expect("tools");
    assert_eq!(tools.len(), 1);
    let tool = &tools[0];
    assert_eq!(tool["name"], "xade_check");
    assert_eq!(tool["description"], expected_description);
    assert_eq!(tool["annotations"]["readOnlyHint"], true);
    assert_eq!(tool["inputSchema"]["type"], "object");
    assert_eq!(tool["inputSchema"]["required"], json!(["paths"]));
    assert_eq!(tool["inputSchema"]["properties"]["paths"]["type"], "array");
    assert_eq!(
        tool["inputSchema"]["properties"]["paths"]["items"]["type"],
        "string"
    );
    let properties = tool["inputSchema"]["properties"]
        .as_object()
        .expect("properties");
    assert_eq!(properties.len(), 1);
    assert!(!properties.contains_key("cwd"));
    assert!(!properties.contains_key("path"));

    let (clean_text, clean_error) = tool_text(&replies[3]);
    assert!(!clean_error);
    assert!(
        clean_text.ends_with("xade-check: ok files=1"),
        "{clean_text}"
    );
    assert!(clean_text.contains("Report as: xade check docs/clean.md"));

    let (broken_text, broken_error) = tool_text(&replies[4]);
    assert!(!broken_error);
    assert!(
        broken_text.ends_with("xade-check: failed files=1 issues=1"),
        "{broken_text}"
    );
    assert!(broken_text.contains("docs/broken.md:1:1: broken local link: missing.md"));

    let (missing_text, missing_error) = tool_text(&replies[5]);
    assert!(missing_error);
    assert_eq!(missing_text, "xade-check: error missing file: missing.md");

    assert_eq!(replies[6]["error"]["code"], -32601);
    assert_eq!(replies[7]["error"]["code"], -32602);
}

#[test]
fn mcp_rejects_outside_paths_without_revealing_existence() {
    let outer = TempDir::new();
    let root = outer.mkdir("root");
    outer.write("root/clean.md", "# Clean\n");
    outer.write("outside.md", "# Outside\n");
    let canonical_root = std::fs::canonicalize(&root).expect("canonical root");
    let input = [
        mcp_check(1, json!({"paths": ["../outside.md"]})),
        mcp_check(2, json!({"paths": ["../missing.md"]})),
        mcp_check(3, json!({"paths": ["clean.md", "../outside.md"]})),
        mcp_check(
            4,
            json!({"paths": [outer.path().join("outside.md").to_string_lossy().to_string()]}),
        ),
        mcp_check(5, json!({"paths": []})),
        mcp_check(
            6,
            json!({"paths": [canonical_root.join("clean.md").to_string_lossy().to_string()]}),
        ),
    ]
    .join("\n");
    let (code, replies, stderr) = mcp_run(&root, &input, crate::mcp::DEFAULT_DEADLINE);
    assert_eq!(code, 0);
    assert!(stderr.is_empty(), "{stderr:?}");
    for (index, reply) in replies.iter().take(4).enumerate() {
        let (text, is_error) = tool_text(reply);
        assert!(is_error, "call {index}: {text}");
        assert_eq!(
            text, "xade-check: error outside the session folder or unreadable",
            "call {index}"
        );
    }
    let (empty_text, empty_error) = tool_text(&replies[4]);
    assert!(empty_error);
    assert_eq!(empty_text, "xade-check: error no paths given");
    let (inside_text, inside_error) = tool_text(&replies[5]);
    assert!(!inside_error, "{inside_text}");
    assert!(inside_text.ends_with("xade-check: ok files=1"));
}

#[cfg(unix)]
#[test]
fn mcp_rejects_symlink_escapes_and_allows_inside_symlinks() {
    let outer = TempDir::new();
    let root = outer.mkdir("root");
    outer.write("root/clean.md", "# Clean\n");
    let outside_dir = outer.mkdir("outside");
    let outside_file = outer.write("outside/secret.md", "# Secret\n");
    std::os::unix::fs::symlink(&outside_file, root.join("escape-file.md"))
        .expect("symlink outside file");
    std::os::unix::fs::symlink(&outside_dir, root.join("escape-dir"))
        .expect("symlink outside folder");
    std::os::unix::fs::symlink(outside_dir.join("gone.md"), root.join("dangling.md"))
        .expect("dangling symlink");
    std::os::unix::fs::symlink(root.join("clean.md"), root.join("inside-link.md"))
        .expect("inside symlink");
    let input = [
        mcp_check(1, json!({"paths": ["escape-file.md"]})),
        mcp_check(2, json!({"paths": ["escape-dir/secret.md"]})),
        mcp_check(3, json!({"paths": ["escape-dir/missing.md"]})),
        mcp_check(4, json!({"paths": ["dangling.md"]})),
        mcp_check(5, json!({"paths": ["inside-link.md"]})),
    ]
    .join("\n");
    let (code, replies, stderr) = mcp_run(&root, &input, crate::mcp::DEFAULT_DEADLINE);
    assert_eq!(code, 0);
    assert!(stderr.is_empty(), "{stderr:?}");
    for (index, reply) in replies.iter().take(4).enumerate() {
        let (text, is_error) = tool_text(reply);
        assert!(is_error, "call {index}: {text}");
        assert_eq!(
            text, "xade-check: error outside the session folder or unreadable",
            "call {index}"
        );
    }
    let (inside_text, inside_error) = tool_text(&replies[4]);
    assert!(!inside_error, "{inside_text}");
    assert!(inside_text.ends_with("xade-check: ok files=1"));
    assert!(inside_text.contains("Report as: xade check inside-link.md"));
}

#[test]
fn mcp_bad_input_returns_tool_error_results() {
    let dir = TempDir::new();
    dir.write("clean.md", "# Clean\n");
    let too_many: Vec<String> = (0..=MAX_PATHS).map(|_| "clean.md".to_string()).collect();
    let input = [
        mcp_request(1, "tools/call", json!({"name": "xade_check"})),
        mcp_check(2, json!({})),
        mcp_check(3, json!({"paths": "clean.md"})),
        mcp_check(4, json!({"paths": ["clean.md", 1]})),
        mcp_check(5, json!({"paths": []})),
        mcp_check(6, json!({"paths": too_many})),
    ]
    .join("\n");
    let (code, replies, stderr) = mcp_run(dir.path(), &input, crate::mcp::DEFAULT_DEADLINE);
    assert_eq!(code, 0);
    assert!(stderr.is_empty(), "{stderr:?}");
    assert_eq!(replies.len(), 6);
    let needles = [
        "missing 'paths'",
        "missing 'paths'",
        "'paths' must be an array of strings",
        "'paths' must contain only strings",
        "no paths given",
        "too many paths",
    ];
    for (reply, needle) in replies.iter().zip(needles) {
        let (text, is_error) = tool_text(reply);
        assert!(is_error, "{text}");
        assert!(text.starts_with("xade-check: error "), "{text}");
        assert!(text.contains(needle), "{text:?} missing {needle:?}");
    }
}

#[test]
fn mcp_cli_rejects_missing_or_invalid_root_with_exit_two_on_stderr() {
    let dir = TempDir::new();
    let file_root = dir.write("not-a-folder.md", "# File\n");
    let ping = mcp_request(1, "ping", json!({}));
    let cases = [
        (vec![], "missing root folder"),
        (
            vec![OsString::from(dir.path()), OsString::from(dir.path())],
            "expected a single root folder",
        ),
        (
            vec![OsString::from(dir.path().join("missing"))],
            "invalid root folder",
        ),
        (vec![OsString::from(&file_root)], "invalid root folder"),
    ];
    for (args, needle) in cases {
        let (code, stdout, stderr) = run_mcp_cli(&args, &ping, crate::mcp::DEFAULT_DEADLINE);
        assert_eq!(code, 2, "args={args:?} stderr={stderr:?}");
        assert!(stdout.is_empty(), "{stdout:?}");
        assert!(stderr.contains(needle), "args={args:?} stderr={stderr:?}");
        assert!(stderr.starts_with("xade --mcp-tools:"), "{stderr:?}");
    }
}

#[test]
fn mcp_deadline_is_injectable() {
    let dir = TempDir::new();
    dir.write("clean.md", "# Clean\n");
    let (code, replies, stderr) = mcp_run(
        dir.path(),
        &mcp_check(1, json!({"paths": ["clean.md"]})),
        Duration::ZERO,
    );
    assert_eq!(code, 0);
    assert!(stderr.is_empty(), "{stderr:?}");
    let (text, is_error) = tool_text(&replies[0]);
    assert!(is_error);
    assert_eq!(text, "xade-check: error timed out");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let _guard = SHELL_ENV_LOCK.lock().expect("shell env lock");
        let root = TempDir::new();
        root.write("slow.sh", "#!/bin/bash\necho ok\n");
        let wrapper = root.write("bin/bash", "#!/bin/sh\nsleep 2\n");
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755))
            .expect("chmod wrapper");
        let previous_path = std::env::var_os("PATH");
        let mut search = vec![root.path().join("bin")];
        if let Some(previous) = &previous_path {
            search.extend(std::env::split_paths(previous));
        }
        std::env::set_var("PATH", std::env::join_paths(search).expect("join PATH"));
        let started = Instant::now();
        let (code, replies, stderr) = mcp_run(
            root.path(),
            &mcp_check(1, json!({"paths": ["slow.sh"]})),
            Duration::from_millis(100),
        );
        let elapsed = started.elapsed();
        match previous_path {
            Some(value) => std::env::set_var("PATH", value),
            None => std::env::remove_var("PATH"),
        }
        assert_eq!(code, 0);
        assert!(stderr.is_empty(), "{stderr:?}");
        let (text, is_error) = tool_text(&replies[0]);
        assert!(is_error);
        assert_eq!(text, "xade-check: error timed out");
        assert!(
            elapsed < Duration::from_secs(2),
            "deadline took {elapsed:?}"
        );
    }
}

#[test]
fn mcp_skips_invalid_utf8_lines_and_continues() {
    let dir = TempDir::new();
    dir.write("clean.md", "# Clean\n");
    let call = mcp_check(2, json!({"paths": ["clean.md"]}));
    let mut input: Vec<u8> = vec![0xff, 0xfe, b'\n'];
    input.extend_from_slice(call.as_bytes());
    input.push(b'\n');
    let args = vec![OsString::from(dir.path())];
    let mut reader: &[u8] = &input;
    let mut output = Vec::new();
    let mut errors = Vec::new();
    let code = crate::mcp::run_cli(
        &args,
        &mut reader,
        &mut output,
        &mut errors,
        crate::mcp::DEFAULT_DEADLINE,
    );
    assert_eq!(code, 0);
    assert!(errors.is_empty());
    let stdout = String::from_utf8(output).expect("utf8 stdout");
    let replies: Vec<serde_json::Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).expect("json line"))
        .collect();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["id"], 2);
    let (text, is_error) = tool_text(&replies[0]);
    assert!(!is_error, "{text}");
    assert!(text.ends_with("xade-check: ok files=1"));
}

#[cfg(unix)]
#[test]
fn mcp_symlinked_root_accepts_absolute_paths_through_the_symlink() {
    let outer = TempDir::new();
    let real = outer.mkdir("real");
    outer.write("real/good.md", "# Good\n");
    let alias = outer.path().join("alias");
    std::os::unix::fs::symlink(&real, &alias).expect("symlink root");
    let good_abs = alias.join("good.md").to_string_lossy().to_string();
    let missing_abs = alias.join("missing.md").to_string_lossy().to_string();
    let input = [
        mcp_check(1, json!({"paths": [good_abs]})),
        mcp_check(2, json!({"paths": [missing_abs]})),
    ]
    .join("\n");
    let (code, replies, stderr) = mcp_run(&alias, &input, crate::mcp::DEFAULT_DEADLINE);
    assert_eq!(code, 0);
    assert!(stderr.is_empty(), "{stderr:?}");
    let (good_text, good_error) = tool_text(&replies[0]);
    assert!(!good_error, "{good_text}");
    assert!(good_text.ends_with("xade-check: ok files=1"), "{good_text}");
    let (missing_text, missing_error) = tool_text(&replies[1]);
    assert!(missing_error);
    assert!(missing_text.contains("missing file: "), "{missing_text}");
    assert!(missing_text.contains("missing.md"), "{missing_text}");
    assert!(
        !missing_text.contains("outside the session folder"),
        "{missing_text}"
    );
}

#[cfg(unix)]
#[test]
fn mcp_unreadable_outside_path_uses_the_generic_outside_error() {
    use std::os::unix::fs::PermissionsExt;

    let outer = TempDir::new();
    let root = outer.mkdir("root");
    outer.write("root/clean.md", "# Clean\n");
    let secret = outer.mkdir("secret");
    std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o000))
        .expect("chmod secret");
    std::os::unix::fs::symlink(&secret, root.join("secret")).expect("symlink secret");
    let input = mcp_check(1, json!({"paths": ["secret/file.md"]}));
    let (code, replies, stderr) = mcp_run(&root, &input, crate::mcp::DEFAULT_DEADLINE);
    std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o755))
        .expect("restore secret");
    assert_eq!(code, 0);
    assert!(stderr.is_empty(), "{stderr:?}");
    let (text, is_error) = tool_text(&replies[0]);
    assert!(is_error);
    assert_eq!(
        text,
        "xade-check: error outside the session folder or unreadable"
    );
}

#[test]
fn yaml_nested_anchors_do_not_copy_subtrees() {
    let dir = TempDir::new();
    let mut text = String::new();
    for level in 0..200 {
        text.push_str(&"  ".repeat(level));
        text.push_str(&format!("n{level}: &a{level}\n"));
    }
    let items_indent = "  ".repeat(200);
    text.push_str(&items_indent);
    text.push_str("items:\n");
    let sequence_indent = "  ".repeat(201);
    for item in 0..1000 {
        text.push_str(&sequence_indent);
        text.push_str(&format!("- item-{item}-abcdefghijklmnopqrstuvwxyz\n"));
    }
    dir.write("nested-anchors.yml", &text);
    let run = check_paths(dir.path(), &[PathBuf::from("nested-anchors.yml")]);
    assert_eq!(run.exit_code(), 0, "{:?}", run.diagnostics);
    assert_eq!(run.files, 1);
    assert_eq!(run.issues, 0);
}
