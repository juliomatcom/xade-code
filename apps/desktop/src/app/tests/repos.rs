//! Nested repos and submodules: the repo around the file in use becomes the git target.

use super::*;
use xade_runtime::git::find_repo_root;

/// A workspace that is no repo, holding `one` (a repo), `group/two` (a repo) and `plain`.
fn workspace(app: &mut App, dir: &Path) -> (WorkspaceId, PathBuf) {
    let root = dir.join("ws");
    for repo in ["one", "group/two"] {
        std::fs::create_dir_all(root.join(repo).join(".git")).unwrap();
        std::fs::create_dir_all(root.join(repo).join("src")).unwrap();
    }
    std::fs::create_dir_all(root.join("plain")).unwrap();
    let id = WorkspaceId::new();
    app.home.workspaces.push(xade_core::Workspace {
        id,
        root_path: root.clone(),
        display_name: "ws".into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    });
    app.home.scope = Some(id);
    (id, root)
}

fn pump_until(app: &mut App, what: &str, done: impl Fn(&App) -> bool) {
    for _ in 0..50 {
        if done(app) {
            return;
        }
        pump(app);
    }
    assert!(done(app), "{what}");
}

fn session_in(app: &mut App, id: WorkspaceId) -> SessionId {
    let mut session = new_session_row();
    session.workspace_id = id;
    let sid = session.id;
    app.insert_vm(session, Vec::new());
    app.add_window(WindowKind::Session(sid));
    app.focus(WindowKind::Session(sid));
    app.view = View::Workspace;
    sid
}

fn tool(app: &mut App, sid: SessionId, call: &str, file: &str, is_error: bool) {
    app.on_provider_event(
        sid,
        ProviderEvent::ToolUse {
            tool_use_id: call.into(),
            name: "Edit".into(),
            input_json: format!(r#"{{"file_path":"{file}","old_string":"a","new_string":"b"}}"#),
        },
    );
    app.on_provider_event(
        sid,
        ProviderEvent::ToolResult {
            tool_use_id: call.into(),
            output: String::new(),
            is_error,
            structured_json: None,
        },
    );
}

#[test]
fn a_file_in_a_nested_repo_makes_that_repo_the_git_target() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (id, root) = workspace(&mut app, &dir);
    let sid = session_in(&mut app, id);
    // Before any lookup the folder itself is shown, and git is not asked about it.
    assert_eq!(app.active_dir(), Some(root.clone()));

    let one = root.join("one");
    tool(
        &mut app,
        sid,
        "t1",
        &one.join("src/a.rs").to_string_lossy(),
        false,
    );
    pump_until(&mut app, "the session follows the repo", |a| {
        a.sessions[&sid].active_repo.as_deref() == Some(one.as_path())
    });
    assert_eq!(app.active_dir(), Some(one.clone()));

    // A deeper repo wins too, and a path relative to the session's folder works.
    let two = root.join("group/two");
    tool(&mut app, sid, "t2", "group/two/src/b.rs", false);
    pump_until(&mut app, "the deeper repo", |a| {
        a.sessions[&sid].active_repo.as_deref() == Some(two.as_path())
    });
    assert_eq!(app.active_dir(), Some(two.clone()));
    assert_eq!(app.workspace_repo.get(&id), Some(&two));

    // The git changes dialog opens on the repo in use.
    app.open_git_changes();
    assert_eq!(app.git_modal.as_ref().map(|m| m.dir.clone()), Some(two));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_failed_tool_call_or_a_path_outside_the_workspace_keeps_the_target() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (id, root) = workspace(&mut app, &dir);
    let sid = session_in(&mut app, id);

    tool(
        &mut app,
        sid,
        "bad",
        &root.join("one/src/a.rs").to_string_lossy(),
        true,
    );
    tool(&mut app, sid, "out", "/etc/hosts", false);
    tool(&mut app, sid, "up", "../elsewhere/x.rs", false);
    assert!(app.sessions[&sid].active_repo.is_none());
    assert!(
        !app.repo_cache.contains_key(&root.join("one/src")),
        "nothing was looked up"
    );
    assert!(app.repo_cache.is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_submodule_beats_its_superproject_and_the_superproject_comes_back() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let root = dir.join("super");
    let sub = root.join("libs/sub");
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::create_dir_all(sub.join("src")).unwrap();
    std::fs::write(sub.join(".git"), "gitdir: ../../.git/modules/sub\n").unwrap();
    let id = WorkspaceId::new();
    app.home.workspaces.push(xade_core::Workspace {
        id,
        root_path: root.clone(),
        display_name: "super".into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    });
    app.home.scope = Some(id);
    let sid = session_in(&mut app, id);

    tool(&mut app, sid, "s1", "libs/sub/src/x.rs", false);
    pump_until(&mut app, "the submodule", |a| {
        a.sessions[&sid].active_repo.as_deref() == Some(sub.as_path())
    });
    tool(&mut app, sid, "s2", "README.md", false);
    pump_until(&mut app, "the superproject", |a| {
        a.sessions[&sid].active_repo.as_deref() == Some(root.as_path())
    });
    assert_eq!(app.active_dir(), Some(root));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_member_of_a_team_moves_the_team_window_to_its_repo() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (id, root) = workspace(&mut app, &dir);
    let now = OffsetDateTime::now_utc();
    let multi_id = MultiSessionId::new();
    let multi = xade_core::MultiSession {
        id: multi_id,
        workspace_id: id,
        title: "t".into(),
        preview_snippet: String::new(),
        created_at: now,
        updated_at: now,
        team_id: None,
        archived: false,
        roles: Vec::new(),
        style: None,

        inline_instructions: None,
    };
    let mut member = new_session_row();
    member.workspace_id = id;
    member.multi_session_id = Some(multi_id);
    member.agent_handle = Some("opus-1".into());
    let sid = member.id;
    app.insert_multi_vm(multi, vec![(member, Vec::new())], Vec::new());
    tool(&mut app, sid, "m1", "one/src/a.rs", false);
    pump_until(&mut app, "the team follows", |a| {
        a.multi_sessions[&multi_id].active_repo.is_some()
    });
    assert_eq!(
        app.multi_sessions[&multi_id].active_repo,
        Some(root.join("one"))
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_repo_that_lost_its_git_folder_is_dropped_but_a_slow_status_is_not() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (id, root) = workspace(&mut app, &dir);
    let one = root.join("one");
    app.repo_cache
        .insert(root.join("one/src"), RepoEntry::Resolved(Some(one.clone())));
    app.workspace_repo.insert(id, one.clone());

    // "Not a repo" with the `.git` still there (a timeout): everything stays.
    app.check_repo_gone(&one);
    pump(&mut app);
    assert_eq!(app.workspace_repo.get(&id), Some(&one));

    std::fs::remove_dir_all(one.join(".git")).unwrap();
    app.check_repo_gone(&one);
    pump_until(&mut app, "the repo is forgotten", |a| {
        a.workspace_repo.is_empty()
    });
    assert!(app.repo_cache.is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

fn dirty(files: &[&Path]) -> GitState {
    GitState::Repo {
        branch: Some("main".into()),
        detached_sha: None,
        has_upstream: false,
        ahead: 0,
        behind: 0,
        staged: 0,
        modified: files.len() as u32,
        untracked: 0,
        changed: files.iter().map(|p| p.to_path_buf()).collect(),
        files: Vec::new(),
        files_truncated: false,
        head_oid: None,
    }
}

#[test]
fn the_tree_colours_dirty_nested_repos_and_the_folders_leading_to_them() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (_, root) = workspace(&mut app, &dir);
    let two = root.join("group/two");
    let file = two.join("src/b.rs");
    app.git.insert(two.clone(), dirty(&[&file]));
    app.git.insert(root.join("one"), dirty(&[]));
    app.rebuild_git_changed();
    let set = &app.git_changed[&root];
    assert!(set.contains(&file) && set.contains(&two) && set.contains(&root.join("group")));
    assert!(
        !set.contains(&root),
        "the workspace row itself is not a folder of the tree"
    );
    assert!(!set.contains(&root.join("one")), "a clean repo stays plain");

    // The workspace root as a repo of its own merges with the nested ones.
    let top = root.join("top.txt");
    app.git.insert(root.clone(), dirty(&[&top]));
    app.rebuild_git_changed();
    let set = &app.git_changed[&root];
    assert!(set.contains(&top) && set.contains(&file));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_session_names_the_path_a_tool_call_touched() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (id, root) = workspace(&mut app, &dir);
    let sid = session_in(&mut app, id);
    for (call, file) in [
        (
            "a",
            root.join("one/src/a.rs").to_string_lossy().into_owned(),
        ),
        ("b", "one/src/b.rs".into()),
        ("c", "one/../group/c.rs".into()),
        ("d", "../x.rs".into()),
        ("e", "/etc/hosts".into()),
    ] {
        app.on_provider_event(
            sid,
            ProviderEvent::ToolUse {
                tool_use_id: call.into(),
                name: "Read".into(),
                input_json: format!(r#"{{"path":"{file}"}}"#),
            },
        );
    }
    let vm = &app.sessions[&sid];
    assert_eq!(vm.touched_path("a"), Some(root.join("one/src/a.rs")));
    assert_eq!(vm.touched_path("b"), Some(root.join("one/src/b.rs")));
    assert_eq!(vm.touched_path("c"), Some(root.join("group/c.rs")));
    assert_eq!(vm.touched_path("d"), None);
    assert_eq!(vm.touched_path("e"), None);
    assert_eq!(vm.touched_path("none"), None);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_folder_outside_every_workspace_is_never_looked_up() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    workspace(&mut app, &dir);
    app.resolve_repo(dir.join("elsewhere"), None, None);
    assert!(app.repo_cache.is_empty());
    assert!(app.events_rx.try_recv().is_err());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn open_in_terminal_starts_a_shell_in_the_clicked_folder() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (_, root) = workspace(&mut app, &dir);
    let folder = root.join("group");
    app.tree_action(TreeAction::OpenTerminal(folder.clone()));
    let Some(WindowKind::Terminal(id)) = app.focused() else {
        panic!("a terminal is focused");
    };
    assert_eq!(app.terminals.get(id).map(|t| t.cwd.clone()), Some(folder));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn focusing_a_file_in_a_nested_repo_switches_the_status_to_it_without_asking_git_about_the_folder()
{
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (_, root) = workspace(&mut app, &dir);
    let one = root.join("one");
    let id = app
        .editors
        .create(Some(one.join("src/a.rs")), "fn a() {}".into());
    app.focus(WindowKind::Editor(id));
    app.view = View::Workspace;
    let ctx = egui::Context::default();
    let frame = |app: &mut App| {
        ctx.run_pass(egui::RawInput::default(), |ctx| app.update(ctx))
            .drop_without_applying_deltas();
    };
    frame(&mut app);
    assert!(
        !app.git.contains_key(&one.join("src")),
        "git is not asked while the repo is looked up"
    );
    for _ in 0..50 {
        if app.git.contains_key(&one) {
            break;
        }
        pump(&mut app);
        frame(&mut app);
    }
    assert_eq!(app.active_dir(), Some(one.clone()));
    assert!(app.git.contains_key(&one));
    assert!(!app.git.contains_key(&one.join("src")));
    assert_eq!(app.git_dir.as_ref(), Some(&one));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_search_of_a_folder_looks_that_folder_up_and_a_loose_file_keeps_the_target() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (id, root) = workspace(&mut app, &dir);
    let sid = session_in(&mut app, id);
    let one = root.join("one");

    // A folder that is the repo itself (not a file in it) names that repo.
    tool(&mut app, sid, "g1", "one", false);
    pump_until(&mut app, "the searched repo", |a| {
        a.sessions[&sid].active_repo.as_deref() == Some(one.as_path())
    });
    // The session's own folder is looked up as it is, not by its parent.
    tool(&mut app, sid, "g2", ".", false);
    // A file in a folder with no repo around it does not take the session out of its repo.
    std::fs::write(root.join("plain/note.txt"), "x").unwrap();
    tool(&mut app, sid, "g3", "plain/note.txt", false);
    pump_until(&mut app, "the lookups", |a| {
        a.repo_cache.get(&root.join("plain")) == Some(&RepoEntry::Resolved(None))
            && a.repo_cache.get(&root) == Some(&RepoEntry::Resolved(None))
    });
    assert_eq!(app.sessions[&sid].active_repo, Some(one));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn real_git_nested_repo_and_submodule_are_found_and_report_their_own_changes() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let dir = std::env::temp_dir().join(format!("xade-nested-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    // On macOS temp_dir() lives under /var -> /private/var; git rev-parse returns the real path.
    let dir = dir.canonicalize().unwrap();
    let git = |cwd: &Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(cwd)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(["-c", "protocol.file.allow=always"])
            .args(args)
            .output();
        match out {
            Ok(o) if o.status.success() => true,
            Ok(o) => panic!("git {args:?}: {}", String::from_utf8_lossy(&o.stderr)),
            Err(_) => false,
        }
    };
    // A plain workspace holding a repo that has a submodule.
    let ws = dir.join("ws");
    let lib = dir.join("lib-origin");
    let sup = ws.join("apps/super");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::create_dir_all(&sup).unwrap();
    if !git(&lib, &["init", "-q", "-b", "main"]) {
        return; // no git: nothing to check
    }
    std::fs::write(lib.join("l.txt"), "lib\n").unwrap();
    git(&lib, &["add", "."]);
    git(&lib, &["commit", "-qm", "lib"]);
    git(&sup, &["init", "-q", "-b", "main"]);
    std::fs::write(sup.join("s.txt"), "super\n").unwrap();
    git(&sup, &["add", "."]);
    git(&sup, &["commit", "-qm", "super"]);
    git(
        &sup,
        &[
            "submodule",
            "add",
            "-q",
            lib.to_str().unwrap(),
            "vendor/lib",
        ],
    );
    git(&sup, &["commit", "-qm", "add submodule"]);
    let sub = sup.join("vendor/lib");
    std::fs::write(sub.join("l.txt"), "changed in the submodule\n").unwrap();
    std::fs::write(sup.join("s.txt"), "changed in the super\n").unwrap();

    // The innermost repo around each file, never above the workspace.
    assert_eq!(find_repo_root(&sub, &ws), Some(sub.clone()));
    assert_eq!(find_repo_root(&sup.join("vendor"), &ws), Some(sup.clone()));
    assert_eq!(find_repo_root(&ws.join("apps"), &ws), None);

    // Each repo's status lists its own files, under the path the lookup returned.
    let changed = |dir: &Path| match rt.block_on(git_status(dir)) {
        GitState::Repo { changed, .. } => changed,
        other => panic!("{other:?}"),
    };
    let sub_changed = changed(&sub);
    assert!(sub_changed.contains(&sub.join("l.txt")));
    assert!(!sub_changed.contains(&sup.join("s.txt")));
    let sup_changed = changed(&sup);
    assert!(sup_changed.contains(&sup.join("s.txt")));
    assert!(
        sup_changed.contains(&sub),
        "the superproject sees its submodule as modified"
    );

    // The git changes dialog follows the repo it is opened on.
    let sub_list = rt
        .block_on(crate::workspace::git::changes::list(&sub))
        .unwrap();
    assert_eq!(
        sub_list
            .files
            .iter()
            .map(|f| f.rel.as_str())
            .collect::<Vec<_>>(),
        ["l.txt"]
    );
    let sup_list = rt
        .block_on(crate::workspace::git::changes::list(&sup))
        .unwrap();
    assert!(sup_list.files.iter().any(|f| f.rel == "s.txt"));
    let _ = std::fs::remove_dir_all(dir);
}

/// A workspace folder holding a plain folder, a repo with a dirty file and, inside it, a nested
/// repo; real git. `None` when git is missing.
fn real_workspace(dir: &Path) -> Option<(PathBuf, PathBuf, PathBuf)> {
    let git = |cwd: &Path, args: &[&str]| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(cwd)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    };
    let root = dir.join("scan-ws");
    let (one, two) = (root.join("one"), root.join("one/vendor/two"));
    std::fs::create_dir_all(&two).ok()?;
    if !git(&one, &["init", "-q", "-b", "main"]) {
        return None;
    }
    git(&two, &["init", "-q", "-b", "main"]);
    std::fs::write(one.join("a.txt"), "a\n").ok()?;
    git(&one, &["add", "a.txt"]);
    git(&one, &["commit", "-qm", "a"]);
    std::fs::write(one.join("a.txt"), "changed\n").ok()?;
    std::fs::write(two.join("new.txt"), "n\n").ok()?;
    Some((root, one, two))
}

#[test]
fn a_scan_lists_the_repos_then_loads_their_statuses_one_by_one_and_colours_the_tree() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let Some((root, one, two)) = real_workspace(&dir) else {
        return;
    };
    let id = WorkspaceId::new();
    app.home.workspaces.push(xade_core::Workspace {
        id,
        root_path: root.clone(),
        display_name: "scan-ws".into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    });
    app.start_git_scan(id);
    assert!(app.git_scans[&id].scanning && app.git_scans[&id].discovery.is_none());
    pump_until(&mut app, "the scan ends", |a| !a.git_scans[&id].scanning);
    let found = app.git_scans[&id].discovery.as_ref().unwrap();
    let paths: Vec<_> = found.repos.iter().map(|r| r.path.clone()).collect();
    assert_eq!(paths, [one.clone(), two.clone()]);
    assert_eq!(found.containing_repo, None);
    // Both statuses are in, and the tree colours the dirty files and the folders to them.
    for repo in [&one, &two] {
        assert!(
            matches!(app.git.get(repo), Some(GitState::Repo { .. })),
            "{repo:?}"
        );
    }
    let GitState::Repo { files, .. } = &app.git[&two] else {
        panic!()
    };
    assert_eq!(files, &[(PathBuf::from("new.txt"), '?')]);
    app.rebuild_git_changed();
    let set = &app.git_changed[&root];
    assert!(set.contains(&one.join("a.txt")) && set.contains(&two.join("new.txt")));
    assert!(set.contains(&one) && set.contains(&one.join("vendor")));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_older_scan_is_dropped_and_a_repo_found_by_a_file_joins_the_list() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (id, root) = workspace(&mut app, &dir);
    app.start_git_scan(id);
    let stale = app.git_scans[&id].gen;
    app.start_git_scan(id);
    assert!(app.git_scans[&id].gen > stale);
    app.on_git_discovery(id, stale, Default::default());
    assert!(
        app.git_scans[&id].discovery.is_none(),
        "an older walk is ignored"
    );
    app.on_git_scan_done(id, stale);
    assert!(app.git_scans[&id].scanning, "and so is its end");
    pump_until(&mut app, "the scan ends", |a| !a.git_scans[&id].scanning);
    let before = app.git_scans[&id].discovery.as_ref().unwrap().repos.len();
    assert_eq!(before, 2, "the two fake repos of the fixture");

    // A repo that appears later is added when a file in it is used, without a new walk.
    let fresh = root.join("plain/fresh");
    std::fs::create_dir_all(fresh.join(".git")).unwrap();
    app.resolve_repo(fresh.join("src"), None, None);
    pump_until(&mut app, "the repo joins", |a| {
        a.git_scans[&id]
            .discovery
            .as_ref()
            .is_some_and(|d| d.repos.iter().any(|r| r.path == fresh))
    });
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_selected_workspace_is_scanned_once_the_app_has_settled_and_not_before() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (id, _) = workspace(&mut app, &dir);
    let ctx = egui::Context::default();
    app.poll_git_window(&ctx);
    assert!(app.git_scans.is_empty(), "too early after launch");
    app.started_at = Instant::now() - Duration::from_secs(5);
    app.poll_git_window(&ctx);
    assert!(app.git_scans.contains_key(&id));
    // Another workspace is not scanned until asked for.
    let other = WorkspaceId::new();
    app.home.workspaces.push(xade_core::Workspace {
        id: other,
        root_path: dir.join("other"),
        display_name: "other".into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    });
    app.poll_git_window(&ctx);
    assert!(!app.git_scans.contains_key(&other));
    app.run_git_action(crate::windows::git::GitAction::Scan(other));
    assert!(app.git_scans.contains_key(&other));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_git_window_opens_once_closes_and_a_file_click_preselects_it_in_the_dialog() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    app.open_git_window();
    app.open_git_window();
    assert!(app.git_window.is_some());
    assert_eq!(app.focused(), Some(WindowKind::Git));
    assert!(app.window_exists(WindowKind::Git));
    app.close_git_window();
    assert!(app.git_window.is_none() && app.layout.is_empty());

    app.run_git_action(crate::windows::git::GitAction::OpenFile(
        dir.clone(),
        "src/a.rs".into(),
    ));
    let modal = app.git_modal.as_ref().unwrap();
    assert_eq!(modal.dir, dir);
    assert_eq!(modal.selected.as_deref(), Some("src/a.rs"));
    app.run_git_action(crate::windows::git::GitAction::OpenRepo(dir.clone()));
    assert_eq!(app.git_modal.as_ref().unwrap().selected, None);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn background_git_reads_wait_their_turn_and_are_asked_once() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let turn = app.git_queue.clone().try_acquire_owned().unwrap();
    app.queue_git_refresh(dir.clone());
    app.queue_git_refresh(dir.clone());
    let wait = Duration::from_millis(200);
    assert!(
        app.events_rx.recv_timeout(wait).is_err(),
        "not its turn yet"
    );
    drop(turn);
    pump(&mut app);
    assert!(app.git.contains_key(&dir) && app.git_inflight.is_empty());
    assert!(app.events_rx.recv_timeout(wait).is_err(), "asked only once");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_scan_answer_does_not_end_a_read_still_waiting_its_turn() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let _turn = app.git_queue.clone().try_acquire_owned().unwrap();
    app.queue_git_refresh(dir.clone());
    app.on_msg(UiMsg::App(Box::new(AppEvent {
        session_id: None,
        kind: AppEventKind::Git {
            dir: dir.clone(),
            state: dirty(&[]),
            scan: true,
        },
    })));
    assert!(app.git.contains_key(&dir));
    assert!(app.git_round.contains(&dir) && app.git_inflight.contains(&dir));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_refresh_takes_over_a_read_still_waiting_its_turn() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let turn = app.git_queue.clone().try_acquire_owned().unwrap();
    app.queue_git_refresh(dir.clone());
    app.refresh_git(dir.clone());
    // Answered with the turn still taken.
    pump(&mut app);
    assert!(app.git.contains_key(&dir));
    assert!(app.git_round.is_empty() && app.git_inflight.is_empty());
    drop(turn);
    let wait = Duration::from_millis(200);
    assert!(app.events_rx.recv_timeout(wait).is_err(), "read only once");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn switching_folders_does_not_postpone_the_tick_which_queues_the_dirty_folders() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (_, root) = workspace(&mut app, &dir);
    let one = root.join("one");
    app.git.insert(one.clone(), dirty(&[&one.join("a.rs")]));
    app.repo_cache
        .insert(root.clone(), RepoEntry::Resolved(None));
    // Holding the turn keeps what was queued in view.
    let _turn = app.git_queue.clone().try_acquire_owned().unwrap();
    let long_ago = Instant::now().checked_sub(GIT_REFRESH).unwrap();
    app.git_checked = long_ago;
    app.sync_active_git();
    assert_eq!(
        app.git_checked, long_ago,
        "only the tick restarts the timer"
    );
    let ctx = egui::Context::default();
    let input = egui::RawInput {
        focused: true,
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| app.update(ui.ctx()));
    out.textures_delta.clear();
    assert!(app.git_checked > long_ago);
    assert!(app.git_round.contains(&one));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_status_that_timed_out_keeps_the_tree_coloured() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (_, root) = workspace(&mut app, &dir);
    let one = root.join("one");
    let timed_out = |dir: &Path| {
        UiMsg::App(Box::new(AppEvent {
            session_id: None,
            kind: AppEventKind::Git {
                dir: dir.to_path_buf(),
                state: GitState::TimedOut,
                scan: false,
            },
        }))
    };
    app.git.insert(one.clone(), dirty(&[&one.join("a.rs")]));
    app.rebuild_git_changed();
    app.on_msg(timed_out(&one));
    assert_eq!(app.git[&one], dirty(&[&one.join("a.rs")]));
    assert!(app.git_changed[&root].contains(&one.join("a.rs")));
    // With no status to keep, the folder stays unknown.
    let two = root.join("group/two");
    app.on_msg(timed_out(&two));
    assert!(!app.git.contains_key(&two));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn every_dirty_status_in_an_open_workspace_is_read_again_so_a_commit_elsewhere_clears_the_tree() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (_, root) = workspace(&mut app, &dir);
    let (one, two) = (root.join("one"), root.join("group/two"));
    // A session's folder inside `one`, left dirty after its last turn.
    let cwd = one.join("src");
    app.git.insert(cwd.clone(), dirty(&[&cwd.join("a.rs")]));
    app.git.insert(two.clone(), dirty(&[&two.join("b.rs")]));
    app.git.insert(root.join("plain"), dirty(&[]));
    let outside = dir.join("elsewhere");
    app.git
        .insert(outside.clone(), dirty(&[&outside.join("c.rs")]));
    let mut got = app.dirty_cached_repos();
    got.sort();
    assert_eq!(got, [two, cwd], "clean and outside statuses are left alone");
    let _ = std::fs::remove_dir_all(dir);
}
