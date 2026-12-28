//! The heuristic risk of a file, from its path, status and size alone. Deterministic and pure: no
//! I/O, the same files always get the same role, risk and reasons.

use std::collections::HashSet;
use std::path::Path;

use super::model::{ChangeStatus, FileRole, ReviewFile, Risk, RiskReason};

/// Matched anywhere inside a lowercased directory name or file stem.
const SENSITIVE_SUBSTRINGS: &[&str] = &[
    "oauth",
    "security",
    "permission",
    "crypto",
    "token",
    "password",
    "secret",
    "credential",
    "session",
    "payment",
    "billing",
    "invoice",
    "migration",
    "schema",
    "middleware",
    "login",
    "authenticat",
    "authoriz",
];

/// Too short to match as a substring (`author`, `oracle`): matched as a whole word, split on
/// separators and camelCase, optionally plural.
const SENSITIVE_WORDS: &[&str] = &["auth", "authn", "authz", "acl"];

/// File stems that say nothing about what they hold: matched to a test by directory only.
const GENERIC_STEMS: &[&str] = &["index", "mod", "main", "lib", "__init__"];

const TEST_DIRS: &[&str] = &["tests", "test", "__tests__", "spec"];

/// Lines at which a change counts as large and as very large.
const LARGE: usize = 80;
const VERY_LARGE: usize = 200;
/// Lines from which a source change without a related test is flagged.
const UNTESTED_MIN: usize = 30;

/// What a file is for, from its path. A test wins over everything (`a.test.json` is a test), then
/// dependency manifests, then docs, then config; anything else is source.
pub fn role_of(path: &str) -> FileRole {
    let lower = path.to_lowercase();
    let mut segs: Vec<&str> = lower.split('/').filter(|s| !s.is_empty()).collect();
    let Some(name) = segs.pop() else {
        return FileRole::Source;
    };
    if is_test(&segs, name) {
        FileRole::Test
    } else if is_manifest(name) {
        FileRole::Config
    } else if is_docs(&segs, name) {
        FileRole::Docs
    } else if is_config(&segs, name) {
        FileRole::Config
    } else {
        FileRole::Source
    }
}

fn extension(name: &str) -> &str {
    name.rsplit_once('.').map_or("", |(_, ext)| ext)
}

fn is_test(dirs: &[&str], name: &str) -> bool {
    dirs.iter().any(|d| TEST_DIRS.contains(d))
        || name.contains(".test.")
        || name.contains(".spec.")
        || name.contains("_test.")
        || name.starts_with("test_")
        || name == "conftest.py"
}

fn is_manifest(name: &str) -> bool {
    matches!(
        name,
        "package.json" | "cargo.toml" | "go.mod" | "pyproject.toml" | "gemfile" | "pom.xml"
    ) || (name.starts_with("requirements") && name.ends_with(".txt"))
        || name.starts_with("build.gradle")
}

fn is_docs(dirs: &[&str], name: &str) -> bool {
    dirs.contains(&"docs")
        || matches!(extension(name), "md" | "mdx" | "rst" | "txt")
        || name.starts_with("license")
        || name.starts_with("changelog")
}

/// Whether a changed path is documentation (shared by changes review and the result card).
pub fn is_docs_path(path: &Path) -> bool {
    let text = path.to_string_lossy().replace('\\', "/").to_lowercase();
    let segs: Vec<&str> = text.split('/').filter(|s| !s.is_empty()).collect();
    let Some((name, dirs)) = segs.split_last() else {
        return false;
    };
    is_docs(dirs, name)
}

fn is_config(dirs: &[&str], name: &str) -> bool {
    dirs.iter()
        .any(|d| matches!(*d, ".github" | "terraform" | "k8s" | "helm" | "infra"))
        || name == "makefile"
        || name.starts_with("dockerfile")
        || name.ends_with(".env.example")
        || matches!(
            extension(name),
            "yml" | "yaml" | "toml" | "json" | "ini" | "tf"
        )
}

/// Fills `risk` and `reasons` of every file, looking at the whole set (a source file is less risky
/// when a related test changed with it). Files arrive with `role`, `status`, `added`, `removed` set.
pub fn assess_all(files: &mut [ReviewFile]) {
    let tests = TestIndex::new(files);
    for file in files.iter_mut() {
        let (risk, reasons) = assess(file, &tests);
        file.risk = risk;
        file.reasons = reasons;
    }
}

fn assess(file: &ReviewFile, tests: &TestIndex) -> (Risk, Vec<RiskReason>) {
    let lines = file.lines();
    let mut score = 0;
    let mut reasons = Vec::new();
    let sensitive = is_sensitive(&file.path);
    if sensitive {
        score += 2;
        reasons.push(RiskReason::SensitivePath);
    }
    if is_manifest(&file_name_lower(&file.path)) {
        score += 1;
        reasons.push(RiskReason::Manifest);
    }
    if file.role == FileRole::Source && file.status == ChangeStatus::Deleted {
        score += 1;
        reasons.push(RiskReason::DeletedCode);
    }
    if lines >= VERY_LARGE {
        score += 2;
        reasons.push(RiskReason::LargeChange);
    } else if lines >= LARGE {
        score += 1;
        reasons.push(RiskReason::LargeChange);
    }
    if file.role == FileRole::Source && lines >= UNTESTED_MIN && !tests.covers(&file.path) {
        score += 1;
        reasons.push(RiskReason::NoTestChange);
    }
    let risk = match score {
        0..=1 => Risk::Low,
        2..=3 => Risk::Medium,
        _ => Risk::High,
    };
    let risk = match file.role {
        FileRole::Test | FileRole::Docs => Risk::Low,
        FileRole::Config if !sensitive => risk.min(Risk::Medium),
        _ => risk,
    };
    (risk, reasons)
}

fn file_name_lower(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_lowercase()
}

/// The stems and directories of the changed test files, to tell whether a source change has a
/// related test change.
struct TestIndex {
    stems: HashSet<String>,
    dirs: HashSet<String>,
}

impl TestIndex {
    fn new(files: &[ReviewFile]) -> Self {
        let mut index = TestIndex {
            stems: HashSet::new(),
            dirs: HashSet::new(),
        };
        for file in files.iter().filter(|f| f.role == FileRole::Test) {
            let segs: Vec<&str> = file.path.split('/').filter(|s| !s.is_empty()).collect();
            let Some((name, dirs)) = segs.split_last() else {
                continue;
            };
            let stem = test_stem(name);
            if !stem.is_empty() {
                index.stems.insert(stem);
            }
            let in_test_dir = dirs
                .iter()
                .any(|d| TEST_DIRS.contains(&d.to_lowercase().as_str()));
            let home = home_dir(dirs);
            // A top-level `tests/` folder says nothing about any one directory.
            if !(in_test_dir && home.is_empty()) {
                index.dirs.insert(home);
            }
        }
        index
    }

    fn covers(&self, source_path: &str) -> bool {
        let segs: Vec<&str> = source_path.split('/').filter(|s| !s.is_empty()).collect();
        let Some((name, dirs)) = segs.split_last() else {
            return false;
        };
        let stem = source_stem(name);
        if !GENERIC_STEMS.contains(&stem.as_str()) && self.stems.contains(&stem) {
            return true;
        }
        let dir = dirs.join("/").to_lowercase();
        self.dirs
            .iter()
            .any(|home| *home == dir || (!home.is_empty() && dir.ends_with(&format!("/{home}"))))
    }
}

/// The directory a test file belongs to: its own with the test folders (`__tests__`) removed.
fn home_dir(dirs: &[&str]) -> String {
    dirs.iter()
        .filter(|d| !TEST_DIRS.contains(&d.to_lowercase().as_str()))
        .map(|d| d.to_lowercase())
        .collect::<Vec<_>>()
        .join("/")
}

fn first_part(name: &str) -> &str {
    name.split('.').next().unwrap_or(name)
}

fn source_stem(name: &str) -> String {
    first_part(name).to_lowercase()
}

/// The name of what a test file tests: `auth.test.ts`, `auth_test.go`, `test_auth.py` and
/// `AuthTest.java` all give `auth`.
fn test_stem(name: &str) -> String {
    let stem = first_part(name);
    let lower = stem.to_lowercase();
    if let Some(rest) = lower.strip_prefix("test_") {
        return rest.to_string();
    }
    for suffix in ["_test", "_tests", "_spec"] {
        if let Some(rest) = lower.strip_suffix(suffix) {
            return rest.to_string();
        }
    }
    for suffix in ["Tests", "Test"] {
        if let Some(rest) = stem.strip_suffix(suffix) {
            if !rest.is_empty() {
                return rest.to_lowercase();
            }
        }
    }
    lower
}

fn is_sensitive(path: &str) -> bool {
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let Some((name, dirs)) = segs.split_last() else {
        return false;
    };
    let lower_name = name.to_lowercase();
    if lower_name.starts_with("dockerfile") || lower_name.ends_with(".tf") {
        return true;
    }
    if dirs
        .iter()
        .any(|d| matches!(d.to_lowercase().as_str(), "terraform" | "k8s" | "helm"))
    {
        return true;
    }
    if dirs.windows(2).any(|pair| {
        pair[0].eq_ignore_ascii_case(".github") && pair[1].eq_ignore_ascii_case("workflows")
    }) {
        return true;
    }
    let stem = match name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem,
        _ => name,
    };
    dirs.iter().copied().chain([stem]).any(name_is_sensitive)
}

fn name_is_sensitive(segment: &str) -> bool {
    let lower = segment.to_lowercase();
    if SENSITIVE_SUBSTRINGS.iter().any(|s| lower.contains(s)) {
        return true;
    }
    split_words(segment).iter().any(|word| {
        SENSITIVE_WORDS
            .iter()
            .any(|w| word == *w || word.strip_suffix('s') == Some(*w))
    })
}

/// Lowercase words of an identifier: split on anything not alphanumeric, on camelCase humps, on
/// acronym ends (`HTTPServer` -> `http`, `server`) and between letters and digits.
fn split_words(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut words = Vec::new();
    let mut word = String::new();
    let mut prev: Option<char> = None;
    for (i, &c) in chars.iter().enumerate() {
        if !c.is_alphanumeric() {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            prev = None;
            continue;
        }
        if let Some(p) = prev {
            let hump = p.is_lowercase() && c.is_uppercase();
            let digit_edge = p.is_alphabetic() != c.is_alphabetic();
            let acronym_end = p.is_uppercase()
                && c.is_uppercase()
                && chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            if (hump || digit_edge || acronym_end) && !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
        }
        word.extend(c.to_lowercase());
        prev = Some(c);
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, status: ChangeStatus, lines: usize) -> ReviewFile {
        ReviewFile {
            path: path.to_string(),
            from: None,
            status,
            added: lines,
            removed: 0,
            role: role_of(path),
            risk: Risk::Low,
            reasons: Vec::new(),
        }
    }

    fn modified(path: &str, lines: usize) -> ReviewFile {
        file(path, ChangeStatus::Modified, lines)
    }

    fn assess_one(f: ReviewFile) -> ReviewFile {
        let mut files = [f];
        assess_all(&mut files);
        let [f] = files;
        f
    }

    fn assess_set(files: Vec<ReviewFile>) -> Vec<ReviewFile> {
        let mut files = files;
        assess_all(&mut files);
        files
    }

    #[test]
    fn role_table() {
        use FileRole::*;
        let cases = [
            // tests
            ("tests/integration.rs", Test),
            ("test/helpers.js", Test),
            ("src/__tests__/a.ts", Test),
            ("spec/models/user_spec.rb", Test),
            ("src/auth_test.go", Test),
            ("src/auth.test.ts", Test),
            ("src/auth.spec.tsx", Test),
            ("pkg/test_auth.py", Test),
            ("pkg/conftest.py", Test),
            ("conftest.py", Test),
            ("src/test/java/FooTest.java", Test),
            // a test wins over every other role
            ("src/data.test.json", Test),
            ("tests/config.yml", Test),
            ("docs/tests/notes.md", Test),
            ("tests/package.json", Test),
            ("tests/README.md", Test),
            // docs
            ("README.md", Docs),
            ("docs/guide.mdx", Docs),
            ("guide.rst", Docs),
            ("notes.txt", Docs),
            ("docs/diagram.png", Docs),
            ("docs/mkdocs.yml", Docs),
            ("LICENSE", Docs),
            ("LICENSE-MIT", Docs),
            ("CHANGELOG.md", Docs),
            ("CHANGELOG", Docs),
            // manifests are config, even where a docs rule would catch them
            ("package.json", Config),
            ("web/package.json", Config),
            ("Cargo.toml", Config),
            ("go.mod", Config),
            ("pyproject.toml", Config),
            ("requirements.txt", Config),
            ("requirements-dev.txt", Config),
            ("docs/requirements.txt", Config),
            ("Gemfile", Config),
            ("pom.xml", Config),
            ("build.gradle", Config),
            ("build.gradle.kts", Config),
            // config
            ("config/app.yml", Config),
            ("config/app.yaml", Config),
            ("rustfmt.toml", Config),
            ("tsconfig.json", Config),
            ("setup.ini", Config),
            (".env.example", Config),
            ("api/.env.example", Config),
            ("Dockerfile", Config),
            ("docker/Dockerfile.dev", Config),
            ("Makefile", Config),
            (".github/workflows/ci.yml", Config),
            (".github/CODEOWNERS", Config),
            ("terraform/main.tf", Config),
            ("infra/net.sh", Config),
            ("k8s/deploy.yaml", Config),
            ("helm/chart/values.yaml", Config),
            ("main.tf", Config),
            // source
            ("src/main.rs", Source),
            ("src/app.tsx", Source),
            ("lib/latest.rs", Source),
            ("src/contest.py", Source),
            ("src/testing_utils.rs", Source),
            ("scripts/build.sh", Source),
            ("Foo.java", Source),
            ("", Source),
        ];
        for (path, want) in cases {
            assert_eq!(role_of(path), want, "{path}");
        }
    }

    #[test]
    fn role_is_case_insensitive() {
        assert_eq!(role_of("Docs/Guide.MD"), FileRole::Docs);
        assert_eq!(role_of("Tests/Foo.rs"), FileRole::Test);
        assert_eq!(role_of("PACKAGE.JSON"), FileRole::Config);
    }

    #[test]
    fn split_words_table() {
        let cases = [
            ("authService", vec!["auth", "service"]),
            ("AuthService", vec!["auth", "service"]),
            ("auth_utils", vec!["auth", "utils"]),
            ("auth-utils", vec!["auth", "utils"]),
            ("HTTPServer", vec!["http", "server"]),
            ("oauth2", vec!["oauth", "2"]),
            ("author", vec!["author"]),
            ("a.b/c", vec!["a", "b", "c"]),
            ("", vec![]),
        ];
        for (text, want) in cases {
            assert_eq!(split_words(text), want, "{text}");
        }
    }

    #[test]
    fn sensitive_paths() {
        let yes = [
            "src/auth/foo.ts",
            "src/auth.ts",
            "src/authn.ts",
            "src/authz/policy.go",
            "src/authService.ts",
            "src/AuthService.ts",
            "src/auth_utils.rs",
            "src/authorize.ts",
            "src/authentication/mod.rs",
            "src/oauth2/callback.ts",
            "src/api/loginForm.tsx",
            "src/api/login.rs",
            "src/middleware/cors.ts",
            "db/migrations/001_init.sql",
            "db/migration.sql",
            "src/billing/invoice.ts",
            "src/payments/stripe.ts",
            "src/schema.graphql",
            "src/crypto.rs",
            "src/utils/tokens.rs",
            "src/Permissions.ts",
            "src/passwords.py",
            "src/secrets/store.rs",
            "src/credentials.json",
            "src/session.rs",
            "src/security/csp.ts",
            "src/acl.rs",
            "Dockerfile",
            "docker/Dockerfile.prod",
            "terraform/main.tf",
            "network.tf",
            "k8s/deploy.yaml",
            "deploy/helm/values.yaml",
            ".github/workflows/ci.yml",
        ];
        for path in yes {
            assert!(is_sensitive(path), "{path}");
        }
        let no = [
            "src/utils.ts",
            "src/author.ts",
            "src/authors/list.ts",
            "src/oracle.rs",
            "src/cache.rs",
            "src/components/Button.tsx",
            ".github/CODEOWNERS",
            ".github/dependabot.yml",
            "infra/net.sh",
            "docs/guide.md",
            "src/app.ts",
            "",
        ];
        for path in no {
            assert!(!is_sensitive(path), "{path}");
        }
    }

    #[test]
    fn sensitive_only_looks_at_directories_and_the_stem() {
        // The extension is not part of the name.
        assert!(!is_sensitive("src/app.auth"));
        assert!(is_sensitive("src/auth.rs"));
    }

    #[test]
    fn plain_source_is_low_with_no_reasons() {
        let f = assess_one(modified("src/utils.ts", 10));
        assert_eq!(f.risk, Risk::Low);
        assert!(f.reasons.is_empty());
    }

    #[test]
    fn sensitive_path_is_medium() {
        let f = assess_one(modified("src/auth/session.ts", 10));
        assert_eq!(f.risk, Risk::Medium);
        assert_eq!(f.reasons, [RiskReason::SensitivePath]);
    }

    #[test]
    fn manifest_alone_is_low_but_flagged() {
        let f = assess_one(modified("package.json", 5));
        assert_eq!(f.risk, Risk::Low);
        assert_eq!(f.reasons, [RiskReason::Manifest]);
    }

    #[test]
    fn manifest_with_a_big_change_is_medium() {
        let f = assess_one(modified("Cargo.toml", 100));
        assert_eq!(f.risk, Risk::Medium);
        assert_eq!(f.reasons, [RiskReason::Manifest, RiskReason::LargeChange]);
        // 300 lines: 1 + 2, still capped at Medium for config.
        let f = assess_one(modified("package.json", 300));
        assert_eq!(f.risk, Risk::Medium);
    }

    #[test]
    fn deleted_source_is_flagged() {
        let f = assess_one(file("src/old.ts", ChangeStatus::Deleted, 10));
        assert_eq!(f.risk, Risk::Low);
        assert_eq!(f.reasons, [RiskReason::DeletedCode]);
        let f = assess_one(file("src/old.ts", ChangeStatus::Deleted, 100));
        // 1 deleted + 1 large + 1 untested
        assert_eq!(f.risk, Risk::Medium);
        assert_eq!(
            f.reasons,
            [
                RiskReason::DeletedCode,
                RiskReason::LargeChange,
                RiskReason::NoTestChange
            ]
        );
    }

    #[test]
    fn deleting_a_non_source_file_is_not_deleted_code() {
        for path in ["README.md", "tests/a.rs", "config/a.yml"] {
            let f = assess_one(file(path, ChangeStatus::Deleted, 10));
            assert!(!f.reasons.contains(&RiskReason::DeletedCode), "{path}");
        }
    }

    #[test]
    fn size_thresholds() {
        // (lines, large?, very large?)
        let cases = [(79, 0), (80, 1), (199, 1), (200, 2)];
        for (lines, points) in cases {
            // A test file never gets NoTestChange, so only the size is scored.
            let f = assess_one(modified("tests/big.rs", lines));
            let large = f.reasons.contains(&RiskReason::LargeChange);
            assert_eq!(large, points > 0, "{lines}");
        }
        // Source with a matching test: only the size counts.
        let set = assess_set(vec![
            modified("src/a.rs", 79),
            modified("src/b.rs", 80),
            modified("src/c.rs", 200),
            modified("src/a.test.rs", 1),
            modified("src/b.test.rs", 1),
            modified("src/c.test.rs", 1),
        ]);
        assert_eq!((set[0].risk, set[0].reasons.len()), (Risk::Low, 0));
        assert_eq!(
            (set[1].risk, set[1].reasons.as_slice()),
            (Risk::Low, &[RiskReason::LargeChange][..])
        );
        assert_eq!(
            (set[2].risk, set[2].reasons.as_slice()),
            (Risk::Medium, &[RiskReason::LargeChange][..])
        );
    }

    #[test]
    fn untested_source_threshold() {
        let f = assess_one(modified("src/a.rs", 29));
        assert!(f.reasons.is_empty());
        let f = assess_one(modified("src/a.rs", 30));
        assert_eq!(f.reasons, [RiskReason::NoTestChange]);
        assert_eq!(f.risk, Risk::Low);
    }

    #[test]
    fn score_bands() {
        // 2 + 2 (very large) + 1 (untested) = 5
        let f = assess_one(modified("src/auth.rs", 200));
        assert_eq!(f.risk, Risk::High);
        // 2 + 1 (untested) = 3
        let f = assess_one(modified("src/auth.rs", 30));
        assert_eq!(f.risk, Risk::Medium);
        // 2 + 1 (large) + 1 (untested) = 4
        let f = assess_one(modified("src/auth.rs", 80));
        assert_eq!(f.risk, Risk::High);
        // 2 alone
        let set = assess_set(vec![modified("src/auth.rs", 10)]);
        assert_eq!(set[0].risk, Risk::Medium);
    }

    #[test]
    fn related_test_removes_the_untested_flag() {
        // (source, test) pairs that relate.
        let related = [
            ("src/auth.ts", "src/auth.test.ts"),
            ("src/auth.ts", "src/auth.spec.ts"),
            ("pkg/auth.go", "pkg/auth_test.go"),
            ("pkg/auth.py", "tests/test_auth.py"),
            ("src/auth.rs", "tests/auth.rs"),
            ("src/auth.service.ts", "src/auth.service.spec.ts"),
            ("src/Auth.java", "src/test/java/AuthTest.java"),
            ("src/Auth.java", "src/test/java/AuthTests.java"),
            ("src/auth/a.ts", "src/auth/__tests__/b.test.ts"),
            ("src/auth/a.ts", "src/auth/b.test.ts"),
            ("src/auth/a.ts", "tests/auth/b.test.ts"),
            ("web/src/ui/a.ts", "tests/ui/b.test.ts"),
            ("a.go", "b_test.go"),
            ("src/Auth.ts", "src/auth.test.ts"),
            ("src/index.ts", "src/index.test.ts"),
        ];
        for (source, test) in related {
            let set = assess_set(vec![modified(source, 40), modified(test, 5)]);
            assert!(
                !set[0].reasons.contains(&RiskReason::NoTestChange),
                "{source} <-> {test}"
            );
        }
    }

    #[test]
    fn unrelated_tests_do_not_count() {
        let unrelated = [
            ("src/a/auth.ts", "src/b/other.test.ts"),
            ("src/auth.ts", "tests/integration.rs"),
            ("src/auth.ts", "tests/test_other.py"),
            ("src/a/auth.ts", "tests/b/auth_flow.test.ts"),
            // a generic stem is matched by directory only
            ("src/a/index.ts", "src/b/index.test.ts"),
            ("src/a/mod.rs", "tests/mod.rs"),
            // a top-level tests folder does not cover the root
            ("main.rs", "tests/foo.rs"),
            // an unrelated name that merely ends like a test
            ("src/a/la.ts", "src/b/latest.test.ts"),
        ];
        for (source, test) in unrelated {
            let set = assess_set(vec![modified(source, 40), modified(test, 5)]);
            assert!(
                set[0].reasons.contains(&RiskReason::NoTestChange),
                "{source} </> {test}"
            );
        }
    }

    #[test]
    fn a_non_test_file_with_the_same_stem_does_not_cover() {
        let set = assess_set(vec![
            modified("src/a/auth.ts", 40),
            modified("src/b/auth.md", 5),
        ]);
        assert!(set[0].reasons.contains(&RiskReason::NoTestChange));
        let set = assess_set(vec![
            modified("src/a/auth.ts", 40),
            modified("src/b/auth.json", 5),
        ]);
        assert!(set[0].reasons.contains(&RiskReason::NoTestChange));
    }

    #[test]
    fn test_and_docs_never_exceed_low() {
        for path in [
            "tests/auth.test.ts",
            "docs/auth.md",
            "docs/migrations.md",
            "src/auth/login.spec.ts",
            "README.md",
        ] {
            let f = assess_one(modified(path, 500));
            assert_eq!(f.risk, Risk::Low, "{path}");
        }
        // A deleted test and a deleted doc are Low too.
        assert_eq!(
            assess_one(file("tests/a.rs", ChangeStatus::Deleted, 500)).risk,
            Risk::Low
        );
    }

    #[test]
    fn config_caps_at_medium_unless_sensitive() {
        let f = assess_one(modified("config/settings.yml", 500));
        assert_eq!(f.risk, Risk::Medium);
        assert_eq!(f.reasons, [RiskReason::LargeChange]);
        // CI is sensitive: 2 + 2
        let f = assess_one(modified(".github/workflows/ci.yml", 300));
        assert_eq!(f.risk, Risk::High);
        assert_eq!(
            f.reasons,
            [RiskReason::SensitivePath, RiskReason::LargeChange]
        );
        let f = assess_one(modified("Dockerfile", 5));
        assert_eq!(f.risk, Risk::Medium);
        let f = assess_one(modified("terraform/main.tf", 5));
        assert_eq!(f.risk, Risk::Medium);
        let f = assess_one(modified("k8s/deploy.yaml", 5));
        assert_eq!(f.risk, Risk::Medium);
        let f = assess_one(modified(".github/dependabot.yml", 5));
        assert_eq!(f.risk, Risk::Low);
    }

    #[test]
    fn reasons_come_in_a_fixed_order_without_duplicates() {
        let f = assess_one(file("src/auth/token.ts", ChangeStatus::Deleted, 300));
        assert_eq!(
            f.reasons,
            [
                RiskReason::SensitivePath,
                RiskReason::DeletedCode,
                RiskReason::LargeChange,
                RiskReason::NoTestChange
            ]
        );
        assert_eq!(f.risk, Risk::High);
    }

    #[test]
    fn old_risk_and_reasons_are_replaced() {
        let mut f = modified("src/utils.ts", 3);
        f.risk = Risk::High;
        f.reasons = vec![RiskReason::Manifest, RiskReason::LargeChange];
        let f = assess_one(f);
        assert_eq!(f.risk, Risk::Low);
        assert!(f.reasons.is_empty());
    }

    #[test]
    fn empty_set_and_order_are_untouched() {
        assess_all(&mut []);
        let set = assess_set(vec![
            modified("z.rs", 1),
            modified("a.rs", 1),
            modified("m.rs", 1),
        ]);
        let paths: Vec<&str> = set.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["z.rs", "a.rs", "m.rs"]);
    }

    #[test]
    fn assessment_is_deterministic_and_independent_of_set_order() {
        let build = || {
            vec![
                modified("src/auth.ts", 120),
                modified("src/auth.test.ts", 20),
                modified("src/db/migrations/001.sql", 40),
                file("src/legacy.ts", ChangeStatus::Deleted, 90),
                modified("package.json", 4),
                modified("README.md", 100),
            ]
        };
        let first = assess_set(build());
        let again = assess_set(build());
        assert_eq!(first, again);
        let mut reversed = build();
        reversed.reverse();
        let mut reversed = assess_set(reversed);
        reversed.reverse();
        assert_eq!(first, reversed);
    }

    #[test]
    fn a_zero_line_rename_is_low() {
        let mut f = file("src/new_name.ts", ChangeStatus::Renamed, 0);
        f.from = Some("src/old_name.ts".to_string());
        let f = assess_one(f);
        assert_eq!(f.risk, Risk::Low);
        assert!(f.reasons.is_empty());
    }

    #[test]
    fn counts_added_and_removed_together() {
        let mut f = modified("tests/x.rs", 0);
        f.added = 50;
        f.removed = 30;
        let f = assess_one(f);
        assert_eq!(f.reasons, [RiskReason::LargeChange]);
    }

    #[test]
    fn doc_paths_share_the_role_heuristic_and_assets_config_styles_are_code() {
        for path in ["README.md", "docs/guide.txt", "a/b/changelog.md", "LICENSE"] {
            assert!(is_docs_path(Path::new(path)), "{path}");
        }
        for path in [
            "src/app.rs",
            "package.json",
            "styles/app.css",
            "assets/logo.png",
            "Makefile",
            "Dockerfile",
        ] {
            assert!(!is_docs_path(Path::new(path)), "{path}");
        }
    }
}
