use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use crate::{
    check_paths, cli, format_file, format_markdown, CheckRun, Diagnostic, ToolsError,
    MAX_FILE_BYTES, MAX_PATHS,
};

static SHELL_ENV_LOCK: Mutex<()> = Mutex::new(());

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
