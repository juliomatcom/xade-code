#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::future::Future;
use std::path::PathBuf;
use std::thread;

use tempfile::TempDir;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;
use xade_core::{
    Delivery, Effort, LocalCheckRun, Message, ProviderId, QuotaKind, QuotaWindow, Role,
    ScheduleStatus, Session, SessionId, SessionOrigin, TaskEnd, TurnCheckRun, UsageTotals,
    Workspace, WorkspaceId, BACKGROUND_END_KEY, CHECK_BRANCH_KEY, TREE_PRINT_KEY,
};
use xade_store::{StoreReader, StoreWriter, WriteOp, WriterHandle, SCHEMA_VERSION};

fn block_on<F: Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(f)
}

struct Fixture {
    _dir: TempDir,
    path: PathBuf,
    writer: WriterHandle,
    reader: StoreReader,
    ws: WorkspaceId,
    base: OffsetDateTime,
}

impl Fixture {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("nested").join("workspace.db");
        let writer = StoreWriter::spawn(&path).unwrap();
        let reader = StoreReader::open(&path).unwrap();
        let ws = WorkspaceId::new();
        writer
            .send(WriteOp::UpsertWorkspace(workspace(ws, "/tmp/project")))
            .unwrap();
        Self {
            _dir: dir,
            path,
            writer,
            reader,
            ws,
            base: OffsetDateTime::now_utc(),
        }
    }

    /// Inserts a session; `age` seconds older than the fixture base time.
    fn add_session(&self, title: &str, age: i64) -> SessionId {
        self.add_session_in(self.ws, title, age)
    }

    fn add_session_in(&self, ws: WorkspaceId, title: &str, age: i64) -> SessionId {
        let s = session(ws, title, self.base - Duration::seconds(age));
        let id = s.id;
        self.writer.send(WriteOp::InsertSession(s)).unwrap();
        id
    }

    fn add_message(&self, session: SessionId, seq: i64, role: Role, text: &str) {
        self.writer
            .send(WriteOp::InsertMessage(message(session, seq, role, text)))
            .unwrap();
    }

    fn search(
        &self,
        scope: Option<WorkspaceId>,
        q: &str,
    ) -> xade_store::Page<xade_store::SessionCard> {
        self.writer.flush().unwrap();
        block_on(self.reader.search(scope, None, q.to_string(), 0, 24)).unwrap()
    }

    fn titles(&self, q: &str) -> Vec<String> {
        self.search(None, q)
            .items
            .into_iter()
            .map(|c| c.title)
            .collect()
    }
}

fn workspace(id: WorkspaceId, root: &str) -> Workspace {
    Workspace {
        id,
        root_path: root.into(),
        display_name: root.rsplit('/').next().unwrap().to_string(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: false,
    }
}

fn session(ws: WorkspaceId, title: &str, at: OffsetDateTime) -> Session {
    Session {
        id: SessionId::new(),
        workspace_id: ws,
        provider_id: ProviderId::Claude,
        provider_session_id: None,
        origin: SessionOrigin::Xade,
        title: title.to_string(),
        preview_snippet: String::new(),
        model_id: "sonnet".into(),
        effort: Effort::Default,
        sent_model_id: String::new(),
        sent_effort: Effort::Default,
        auto_mode: false,
        checks_enabled: true,
        checks_announced: true,
        instructed_session: None,
        usage: UsageTotals::default(),
        created_at: at,
        updated_at: at,
        multi_session_id: None,
        agent_handle: None,
        schedule_status: None,
        archived: false,
        worktree_path: None,
        worktree_landed_at: None,
    }
}

fn message(session: SessionId, seq: i64, role: Role, text: &str) -> Message {
    Message {
        id: Uuid::new_v4(),
        session_id: session,
        seq,
        role,
        content_text: text.to_string(),
        thinking_text: None,
        tool_name: None,
        tool_use_id: None,
        tool_payload_json: None,
        is_error: false,
        created_at: OffsetDateTime::now_utc(),
        provider_id: None,
        sender_handle: None,
        starts_turn: false,
    }
}

fn user_version(path: &std::path::Path) -> u32 {
    rusqlite::Connection::open(path)
        .unwrap()
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap()
}

#[test]
fn migrations_are_idempotent_across_reopen() {
    let f = Fixture::new();
    f.add_session("first", 0);
    f.writer.flush().unwrap();
    assert_eq!(user_version(&f.path), SCHEMA_VERSION);
    let before = block_on(f.reader.list_sessions(None, None, 0, 24)).unwrap();

    for _ in 0..2 {
        let again = StoreWriter::spawn(&f.path).unwrap();
        again.flush().unwrap();
        assert_eq!(user_version(&f.path), SCHEMA_VERSION);
    }
    let after = block_on(f.reader.list_sessions(None, None, 0, 24)).unwrap();
    assert_eq!(before, after);
}

#[test]
fn a_database_from_before_message_providers_opens_unchanged_and_gains_the_column() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("workspace.db");
    let (ws, id) = (WorkspaceId::new(), SessionId::new());
    {
        let writer = StoreWriter::spawn(&path).unwrap();
        writer
            .send(WriteOp::UpsertWorkspace(workspace(ws, "/tmp/project")))
            .unwrap();
        let mut s = session(ws, "Old", OffsetDateTime::now_utc());
        s.id = id;
        writer.send(WriteOp::InsertSession(s)).unwrap();
        writer
            .send(WriteOp::InsertMessage(message(
                id,
                1,
                Role::User,
                "old text",
            )))
            .unwrap();
        writer.flush().unwrap();
    }
    // Back to schema version 4: strip V6 and V5 additions, then set user_version = 4.
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "DROP TRIGGER multi_sessions_search_ai;
         DROP TRIGGER multi_sessions_search_au;
         DROP TRIGGER multi_sessions_search_ad;
         DROP TRIGGER team_messages_search_ai;
         DROP TRIGGER sessions_search_ai;
         DROP TRIGGER sessions_search_au;
         DROP TRIGGER messages_search_ai;
         DROP TABLE team_messages;
         DROP INDEX sessions_multi;
         DROP INDEX sessions_multi_handle;
         ALTER TABLE sessions DROP COLUMN multi_session_id;
         ALTER TABLE sessions DROP COLUMN agent_handle;
         ALTER TABLE sessions DROP COLUMN member_order;
         ALTER TABLE sessions DROP COLUMN schedule_status;
         ALTER TABLE sessions DROP COLUMN reported_cost_usd;
         ALTER TABLE sessions DROP COLUMN archived;
         ALTER TABLE sessions DROP COLUMN checks_announced;
         ALTER TABLE sessions DROP COLUMN instructed_session;
         ALTER TABLE sessions DROP COLUMN worktree_path;
         ALTER TABLE sessions DROP COLUMN worktree_landed_at;
         ALTER TABLE sessions DROP COLUMN checks_enabled;
         DROP TABLE turn_usage;
         DROP TABLE multi_sessions;
         DROP TABLE check_runs;
         DROP TABLE turn_checks; DROP TABLE solo_picks;
         DROP TABLE parked_conversations;
         ALTER TABLE sessions DROP COLUMN handoff_after_seq;
         ALTER TABLE messages DROP COLUMN starts_turn;
         ALTER TABLE messages DROP COLUMN sender_handle;
         ALTER TABLE messages DROP COLUMN provider_id;
         CREATE TRIGGER sessions_search_ai AFTER INSERT ON sessions
         BEGIN
             INSERT INTO search_index(text, session_id, source)
             VALUES (new.title, new.id, 'title');
         END;
         CREATE TRIGGER sessions_search_au AFTER UPDATE OF title ON sessions
         WHEN old.title <> new.title
         BEGIN
             DELETE FROM search_index WHERE session_id = old.id AND source = 'title';
             INSERT INTO search_index(text, session_id, source)
             VALUES (new.title, new.id, 'title');
         END;
         CREATE TRIGGER messages_search_ai AFTER INSERT ON messages
         WHEN new.role IN ('user', 'assistant') AND new.content_text <> ''
         BEGIN
             INSERT INTO search_index(text, session_id, source)
             VALUES (new.content_text, new.session_id, 'msg');
         END;
         PRAGMA user_version = 4;",
    )
    .unwrap();
    drop(conn);

    let writer = StoreWriter::spawn(&path).unwrap();
    let reader = StoreReader::open(&path).unwrap();
    assert_eq!(user_version(&path), SCHEMA_VERSION);
    let (row, msgs) = block_on(reader.load_session(id)).unwrap();
    assert_eq!(msgs.len(), 1);
    assert_eq!(row.instructed_session, None);
    assert_eq!(
        (msgs[0].content_text.as_str(), msgs[0].provider_id),
        ("old text", None)
    );
    let mut m = message(id, 2, Role::Assistant, "new text");
    m.provider_id = Some(ProviderId::Claude);
    writer.send(WriteOp::InsertMessage(m)).unwrap();
    writer.flush().unwrap();
    let (_, msgs) = block_on(reader.load_session(id)).unwrap();
    assert_eq!(msgs[1].provider_id, Some(ProviderId::Claude));
}

#[test]
fn wal_mode_is_enabled() {
    let f = Fixture::new();
    let mode: String = rusqlite::Connection::open(&f.path)
        .unwrap()
        .pragma_query_value(None, "journal_mode", |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
}

#[test]
fn pagination_returns_24_then_6_of_30() {
    let f = Fixture::new();
    for i in 0..30 {
        let id = f.add_session(&format!("session {i:02}"), 100 - i);
        f.add_message(id, 1, Role::User, "hello");
    }
    f.writer.flush().unwrap();
    let p0 = block_on(f.reader.list_sessions(Some(f.ws), None, 0, 24)).unwrap();
    let p1 = block_on(f.reader.list_sessions(Some(f.ws), None, 1, 24)).unwrap();
    assert_eq!((p0.items.len(), p0.total), (24, 30));
    assert_eq!((p1.items.len(), p1.total), (6, 30));
    assert_eq!((p1.page, p1.page_size), (1, 24));
}

#[test]
fn sessions_list_newest_first_and_respect_scope() {
    let f = Fixture::new();
    let other = WorkspaceId::new();
    f.writer
        .send(WriteOp::UpsertWorkspace(workspace(other, "/tmp/other")))
        .unwrap();
    f.add_session("old", 50);
    f.add_session("new", 1);
    f.add_session_in(other, "elsewhere", 10);
    f.writer.flush().unwrap();
    let all = block_on(f.reader.list_sessions(None, None, 0, 24)).unwrap();
    let titles: Vec<_> = all.items.iter().map(|c| c.title.as_str()).collect();
    assert_eq!(titles, ["new", "elsewhere", "old"]);
    let scoped = block_on(f.reader.list_sessions(Some(f.ws), None, 0, 24)).unwrap();
    assert_eq!(scoped.total, 2);
}

#[test]
fn workspaces_sorted_by_last_opened() {
    let f = Fixture::new();
    let second = WorkspaceId::new();
    let mut w = workspace(second, "/tmp/second");
    w.last_opened_at += Duration::hours(1);
    f.writer.send(WriteOp::UpsertWorkspace(w)).unwrap();
    f.writer.flush().unwrap();
    let list = block_on(f.reader.list_workspaces()).unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].id, second);

    f.writer.send(WriteOp::TouchWorkspace(f.ws)).unwrap();
    f.writer
        .send(WriteOp::UpsertWorkspace(w_open(second)))
        .unwrap();
    f.writer.flush().unwrap();
    let list = block_on(f.reader.list_workspaces()).unwrap();
    assert_eq!(list.len(), 2, "same root_path upserts in place");
}

fn w_open(id: WorkspaceId) -> Workspace {
    Workspace {
        is_open: true,
        ..workspace(id, "/tmp/second")
    }
}

#[test]
fn message_body_word_finds_session_with_excerpt() {
    let f = Fixture::new();
    let a = f.add_session("Unrelated title", 5);
    f.add_session("Another one", 4);
    f.add_message(
        a,
        1,
        Role::User,
        "please investigate the flaky websocket reconnect",
    );
    f.add_message(
        a,
        2,
        Role::ToolCall,
        "websocket tool call text is not indexed",
    );
    let found = f.search(None, "websocket").items;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].session_id(), Some(a));
    assert!(found[0].excerpt.as_deref().unwrap().contains("websocket"));
}

#[test]
fn tool_and_system_messages_are_not_indexed() {
    let f = Fixture::new();
    let a = f.add_session("Plain", 1);
    f.add_message(a, 1, Role::ToolResult, "zebrafish output");
    f.add_message(a, 2, Role::System, "zebrafish system");
    assert!(f.titles("zebrafish").is_empty());
}

#[test]
fn fuzzy_title_matches_refactr() {
    let f = Fixture::new();
    f.add_session("Refactor auth middleware", 3);
    f.add_session("Write release notes", 2);
    assert_eq!(f.titles("refactr"), ["Refactor auth middleware"]);
}

#[test]
fn unrelated_fuzzy_noise_is_filtered() {
    let f = Fixture::new();
    f.add_session("Write release notes", 2);
    assert!(f.titles("qzx").is_empty());
}

#[test]
fn two_char_query_uses_like_on_title_and_preview() {
    let f = Fixture::new();
    f.add_session("Fix CI", 3);
    let b = f.add_session("Other", 2);
    f.add_message(b, 1, Role::User, "run the ci pipeline");
    f.add_session("Nothing", 1);
    let titles = f.titles("ci");
    assert_eq!(titles.len(), 2);
    assert!(titles.contains(&"Fix CI".to_string()));
    assert!(titles.contains(&"Other".to_string()));
    assert_eq!(f.titles(" 100% ").len(), 0, "wildcards are literal");
    assert_eq!(f.titles("%").len(), 0);
}

#[test]
fn quotes_and_operators_do_not_error() {
    let f = Fixture::new();
    f.add_session("Use \"quoted\" text", 1);
    for q in [
        "\"",
        "*",
        "a\"b*",
        "\"\"\"",
        "foo*",
        "NEAR(a b)",
        "x AND",
        "(",
        "title:foo",
        "-bar baz",
        "'; DROP TABLE sessions; --",
    ] {
        let _ = f.search(None, q);
    }
    assert_eq!(f.titles("\"quoted\""), ["Use \"quoted\" text"]);
}

#[test]
fn empty_query_lists_everything() {
    let f = Fixture::new();
    f.add_session("a", 2);
    f.add_session("b", 1);
    assert_eq!(f.search(None, "   ").total, 2);
}

#[test]
fn ranking_exact_title_then_fts_then_fuzzy() {
    let f = Fixture::new();
    // Fuzzy-only: "deploy" is a subsequence but not a substring (extra "o").
    let fuzzy = f.add_session("Deplooy staging", 1);
    // FTS-only: body mention, newest of the matching sessions' ties irrelevant.
    let body = f.add_session("Unrelated", 2);
    f.add_message(body, 1, Role::Assistant, "we should deploy on friday");
    // Exact title substring, oldest.
    let exact = f.add_session("Plan the DEPLOY pipeline", 100);
    let hits = f.search(None, "deploy").items;
    let ids: Vec<_> = hits
        .iter()
        .filter_map(xade_store::SessionCard::session_id)
        .collect();
    assert_eq!(ids, [exact, body, fuzzy]);
}

#[test]
fn ties_in_a_tier_go_to_most_recently_updated() {
    let f = Fixture::new();
    let old = f.add_session("deploy old", 100);
    let new = f.add_session("deploy new", 1);
    let ids: Vec<_> = f
        .search(None, "deploy")
        .items
        .iter()
        .filter_map(xade_store::SessionCard::session_id)
        .collect();
    assert_eq!(ids, [new, old]);
}

#[test]
fn search_respects_scope() {
    let f = Fixture::new();
    let other = WorkspaceId::new();
    f.writer
        .send(WriteOp::UpsertWorkspace(workspace(other, "/tmp/other")))
        .unwrap();
    f.add_session("Refactor here", 2);
    f.add_session_in(other, "Refactor there", 1);
    assert_eq!(f.search(Some(f.ws), "refactor").total, 1);
    assert_eq!(f.search(None, "refactor").total, 2);
}

#[test]
fn search_paginates() {
    let f = Fixture::new();
    for i in 0..30 {
        f.add_session(&format!("deploy {i}"), i);
    }
    f.writer.flush().unwrap();
    let p1 = block_on(f.reader.search(None, None, "deploy".into(), 1, 24)).unwrap();
    assert_eq!((p1.items.len(), p1.total), (6, 30));
}

#[test]
fn title_update_reindexes_and_delete_cascades() {
    let f = Fixture::new();
    let id = f.add_session("Alpha topic", 1);
    f.add_message(id, 1, Role::User, "gamma body");
    assert_eq!(f.titles("alpha").len(), 1);
    f.writer
        .send(WriteOp::UpdateSession {
            id,
            title: Some("Beta topic".into()),
            provider_session_id: None,
            model_id: None,
            effort: None,
            auto_mode: None,
            checks_enabled: None,
            checks_announced: None,
            instructed_session: None,
            preview_snippet: None,
            usage: None,
        })
        .unwrap();
    assert!(f.titles("alpha").is_empty());
    assert_eq!(f.titles("beta").len(), 1);

    let conn = rusqlite::Connection::open(&f.path).unwrap();
    conn.execute("PRAGMA foreign_keys = ON", []).unwrap();
    conn.execute("DELETE FROM sessions WHERE id = ?1", [id.0.to_string()])
        .unwrap();
    assert!(f.titles("beta").is_empty());
    assert!(f.titles("gamma").is_empty());
}

#[test]
fn checks_enabled_round_trips_updates_and_survives_import_refresh() {
    let f = Fixture::new();
    let mut s = session(f.ws, "checks off", f.base);
    s.checks_enabled = false;
    let id = s.id;
    f.writer.send(WriteOp::InsertSession(s)).unwrap();
    f.writer.flush().unwrap();
    let (row, _) = block_on(f.reader.load_session(id)).unwrap();
    assert!(!row.checks_enabled);

    let update = |checks_enabled| WriteOp::UpdateSession {
        id,
        title: None,
        provider_session_id: None,
        model_id: None,
        effort: None,
        auto_mode: None,
        checks_enabled,
        checks_announced: None,
        instructed_session: None,
        preview_snippet: None,
        usage: None,
    };
    f.writer.send(update(Some(true))).unwrap();
    f.writer.flush().unwrap();
    assert!(
        block_on(f.reader.load_session(id))
            .unwrap()
            .0
            .checks_enabled
    );
    f.writer.send(update(None)).unwrap();
    f.writer.flush().unwrap();
    assert!(
        block_on(f.reader.load_session(id))
            .unwrap()
            .0
            .checks_enabled
    );

    // The instruction receipt is a nullable provider session id and round-trips as such.
    f.writer
        .send(WriteOp::UpdateSession {
            id,
            title: None,
            provider_session_id: None,
            model_id: None,
            effort: None,
            auto_mode: None,
            checks_enabled: None,
            checks_announced: None,
            instructed_session: Some("psid-2".into()),
            preview_snippet: None,
            usage: None,
        })
        .unwrap();
    f.writer.flush().unwrap();
    let (row, _) = block_on(f.reader.load_session(id)).unwrap();
    assert_eq!(row.instructed_session.as_deref(), Some("psid-2"));

    // A provider history refresh updates an imported session but keeps the user's checks toggle.
    let mut imported = session(f.ws, "imported", f.base);
    imported.provider_id = ProviderId::Claude;
    imported.provider_session_id = Some("psid-checks".into());
    imported.origin = SessionOrigin::ClaudeCode;
    imported.checks_enabled = false;
    let imported_id = imported.id;
    f.writer.send(WriteOp::InsertSession(imported)).unwrap();
    f.writer.flush().unwrap();
    let mut refreshed = session(f.ws, "refreshed", f.base);
    refreshed.provider_id = ProviderId::Claude;
    refreshed.provider_session_id = Some("psid-checks".into());
    refreshed.origin = SessionOrigin::ClaudeCode;
    refreshed.checks_enabled = true;
    f.writer
        .send(WriteOp::ImportSession {
            session: refreshed,
            messages: Vec::new(),
            workspace_root: PathBuf::from("/tmp/project"),
        })
        .unwrap();
    f.writer.flush().unwrap();
    let (row, _) = block_on(f.reader.load_session(imported_id)).unwrap();
    assert_eq!(row.title, "refreshed");
    assert!(
        !row.checks_enabled,
        "refresh preserves the stored checks toggle"
    );
}

fn local_run(
    session_id: SessionId,
    id: &str,
    command: &str,
    exit_code: Option<i32>,
    output: &str,
    started_at: OffsetDateTime,
    tree_print: Option<&str>,
) -> LocalCheckRun {
    LocalCheckRun {
        id: id.into(),
        session_id,
        command: command.into(),
        exit_code,
        output: output.into(),
        started_at,
        ended_at: started_at + Duration::seconds(1),
        tree_print: tree_print.map(str::to_string),
        output_cut: false,
        branch: None,
    }
}

fn turn_check_run(
    sid: SessionId,
    anchor: Uuid,
    id: &str,
    command: &str,
    exit_code: Option<i32>,
    output: &str,
    started_at: OffsetDateTime,
) -> TurnCheckRun {
    TurnCheckRun {
        id: id.into(),
        session_id: sid,
        anchor_id: anchor,
        command: command.into(),
        exit_code,
        output: output.into(),
        started_at,
        ended_at: started_at + Duration::seconds(1),
        tree_print: None,
        output_cut: false,
        branch: None,
    }
}

#[test]
fn check_runs_migration_adds_the_table_to_an_older_database() {
    let f = Fixture::new();
    let sid = f.add_session("older", 0);
    f.writer.flush().unwrap();
    let conn = rusqlite::Connection::open(&f.path).unwrap();
    conn.execute_batch(
        "DROP TABLE check_runs; DROP TABLE turn_checks; DROP TABLE solo_picks; DROP TABLE parked_conversations;
         ALTER TABLE sessions DROP COLUMN handoff_after_seq;
         ALTER TABLE sessions DROP COLUMN worktree_path;
         ALTER TABLE sessions DROP COLUMN worktree_landed_at;
         ALTER TABLE multi_sessions DROP COLUMN roles;
         ALTER TABLE multi_sessions DROP COLUMN style;
         ALTER TABLE multi_sessions DROP COLUMN instructions;
         ALTER TABLE team_messages DROP COLUMN requested;
         PRAGMA user_version = 16;",
    )
    .unwrap();
    drop(conn);

    let writer = StoreWriter::spawn(&f.path).unwrap();
    let reader = StoreReader::open(&f.path).unwrap();
    writer.flush().unwrap();
    assert_eq!(user_version(&f.path), SCHEMA_VERSION);
    let (session, _) = block_on(reader.load_session(sid)).unwrap();
    assert_eq!(session.title, "older");
    assert!(block_on(reader.check_runs(sid)).unwrap().is_empty());
    writer
        .send(WriteOp::SaveCheckRun(local_run(
            sid,
            "r1",
            "cargo test",
            Some(0),
            "ok",
            f.base,
            None,
        )))
        .unwrap();
    writer.flush().unwrap();
    assert_eq!(block_on(reader.check_runs(sid)).unwrap().len(), 1);
}

#[test]
fn v24_turn_checks_migration_and_round_trip() {
    let f = Fixture::new();
    let sid = f.add_session("turn checks", 0);
    f.writer.flush().unwrap();
    let conn = rusqlite::Connection::open(&f.path).unwrap();
    conn.execute_batch(
        "DROP TABLE turn_checks; DROP TABLE solo_picks;
         PRAGMA user_version = 23;",
    )
    .unwrap();
    drop(conn);

    let writer = StoreWriter::spawn(&f.path).unwrap();
    let reader = StoreReader::open(&f.path).unwrap();
    writer.flush().unwrap();
    assert_eq!(user_version(&f.path), SCHEMA_VERSION);
    let (session, _) = block_on(reader.load_session(sid)).unwrap();
    assert_eq!(session.title, "turn checks");
    assert!(block_on(reader.turn_checks(sid)).unwrap().is_empty());

    let anchor1 = Uuid::new_v4();
    let anchor2 = Uuid::new_v4();
    let started = OffsetDateTime::UNIX_EPOCH + Duration::seconds(5_000);
    let mut first = turn_check_run(
        sid,
        anchor1,
        "r1",
        "xade check a.md",
        Some(0),
        "ok",
        started,
    );
    first.tree_print = Some("print".into());
    first.branch = Some("main".into());
    first.output_cut = true;
    let second = turn_check_run(
        sid,
        anchor2,
        "r2",
        "xade check b.md",
        Some(1),
        "failed",
        started + Duration::seconds(10),
    );
    writer.send(WriteOp::SaveTurnCheck(second.clone())).unwrap();
    writer.send(WriteOp::SaveTurnCheck(first.clone())).unwrap();
    writer.flush().unwrap();
    let got = block_on(reader.turn_checks(sid)).unwrap();
    assert_eq!(got, vec![first.clone(), second.clone()]);
    assert_eq!(got[0].anchor_id, anchor1);
    assert!(got[0].output_cut);
    assert_eq!(got[0].branch.as_deref(), Some("main"));

    let mut replaced = first.clone();
    replaced.exit_code = Some(1);
    replaced.output = "broken".into();
    replaced.tree_print = None;
    writer
        .send(WriteOp::SaveTurnCheck(replaced.clone()))
        .unwrap();
    writer.flush().unwrap();
    assert_eq!(
        block_on(reader.turn_checks(sid)).unwrap(),
        vec![replaced, second.clone()]
    );

    writer
        .send(WriteOp::DeleteTurnChecks {
            session_id: sid,
            anchors: vec![anchor2],
        })
        .unwrap();
    writer.flush().unwrap();
    assert_eq!(block_on(reader.turn_checks(sid)).unwrap().len(), 1);
}

#[test]
fn turn_checks_survive_only_their_anchor_and_session() {
    let f = Fixture::new();
    let sid = f.add_session("rewind", 0);
    let keep = f.add_session("keep", 0);
    let first = message(sid, 1, Role::User, "first");
    let second = message(sid, 2, Role::User, "second");
    let first_id = first.id;
    let second_id = second.id;
    f.writer.send(WriteOp::InsertMessage(first)).unwrap();
    f.writer.send(WriteOp::InsertMessage(second)).unwrap();
    f.writer
        .send(WriteOp::SaveTurnCheck(turn_check_run(
            sid,
            first_id,
            "r1",
            "xade check a.md",
            Some(0),
            "ok",
            f.base,
        )))
        .unwrap();
    f.writer
        .send(WriteOp::SaveTurnCheck(turn_check_run(
            sid,
            second_id,
            "r2",
            "xade check a.md",
            Some(1),
            "bad",
            f.base + Duration::seconds(1),
        )))
        .unwrap();
    f.writer
        .send(WriteOp::SaveTurnCheck(turn_check_run(
            keep,
            Uuid::new_v4(),
            "r3",
            "xade check a.md",
            Some(0),
            "ok",
            f.base,
        )))
        .unwrap();
    f.writer.flush().unwrap();

    f.writer
        .send(WriteOp::TruncateSessionMessages {
            session_id: sid,
            from_seq: 2,
        })
        .unwrap();
    f.writer.flush().unwrap();
    let left = block_on(f.reader.turn_checks(sid)).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].anchor_id, first_id);
    assert_eq!(block_on(f.reader.turn_checks(keep)).unwrap().len(), 1);

    f.writer.send(WriteOp::DeleteSession(sid)).unwrap();
    f.writer.flush().unwrap();
    assert!(block_on(f.reader.turn_checks(sid)).unwrap().is_empty());
    assert_eq!(block_on(f.reader.turn_checks(keep)).unwrap().len(), 1);
}

#[test]
fn check_runs_branch_migration_and_round_trip() {
    let f = Fixture::new();
    let sid = f.add_session("branch", 0);
    f.writer.flush().unwrap();
    let conn = rusqlite::Connection::open(&f.path).unwrap();
    conn.execute_batch(
        "DROP TABLE check_runs;
         DROP TABLE turn_checks; DROP TABLE solo_picks;
         DROP TABLE parked_conversations;
         ALTER TABLE sessions DROP COLUMN handoff_after_seq;
         ALTER TABLE sessions DROP COLUMN worktree_path;
         ALTER TABLE sessions DROP COLUMN worktree_landed_at;
         ALTER TABLE multi_sessions DROP COLUMN roles;
         ALTER TABLE multi_sessions DROP COLUMN style;
         ALTER TABLE multi_sessions DROP COLUMN instructions;
         ALTER TABLE team_messages DROP COLUMN requested;
         CREATE TABLE check_runs (
            session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
            command TEXT NOT NULL,
            id TEXT NOT NULL,
            exit_code INTEGER,
            output TEXT NOT NULL,
            started_at TEXT NOT NULL,
            ended_at TEXT NOT NULL,
            tree_print TEXT,
            output_cut INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (session_id, command)
         );
         PRAGMA user_version = 17;",
    )
    .unwrap();
    drop(conn);

    let writer = StoreWriter::spawn(&f.path).unwrap();
    let reader = StoreReader::open(&f.path).unwrap();
    writer.flush().unwrap();
    assert_eq!(user_version(&f.path), SCHEMA_VERSION);

    let mut run = local_run(
        sid,
        "r1",
        "cargo test",
        Some(0),
        "ok",
        f.base,
        Some("print"),
    );
    run.branch = Some("feature/x".into());
    writer.send(WriteOp::SaveCheckRun(run.clone())).unwrap();
    writer.flush().unwrap();
    let got = block_on(reader.check_runs(sid)).unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].branch.as_deref(), Some("feature/x"));
    assert_eq!(got[0].tree_print.as_deref(), Some("print"));

    run.branch = None;
    writer.send(WriteOp::SaveCheckRun(run)).unwrap();
    writer.flush().unwrap();
    let got = block_on(reader.check_runs(sid)).unwrap();
    assert_eq!(got[0].branch, None);
}

#[test]
fn payload_keeps_tree_print_background_end_and_branch_in_any_order() {
    let f = Fixture::new();
    let sid = f.add_session("keys", 0);
    let orders = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    for (i, _) in orders.iter().enumerate() {
        let mut m = message(sid, i as i64 + 1, Role::ToolResult, "ok");
        m.tool_use_id = Some(format!("call-{i}"));
        m.tool_payload_json = Some(r#"{"keep":1}"#.into());
        f.writer.send(WriteOp::InsertMessage(m)).unwrap();
    }
    f.writer.flush().unwrap();
    for (i, order) in orders.iter().enumerate() {
        let tool = format!("call-{i}");
        for op in order {
            match op {
                0 => f
                    .writer
                    .send(WriteOp::SetTreePrint {
                        session_id: sid,
                        tool_use_id: tool.clone(),
                        print: "print".into(),
                    })
                    .unwrap(),
                1 => f
                    .writer
                    .send(WriteOp::SetBackgroundEnd {
                        session_id: sid,
                        tool_use_id: tool.clone(),
                        end: TaskEnd::Completed,
                    })
                    .unwrap(),
                _ => f
                    .writer
                    .send(WriteOp::SetCheckBranch {
                        session_id: sid,
                        tool_use_id: tool.clone(),
                        branch: "feature/x".into(),
                    })
                    .unwrap(),
            }
        }
    }
    f.writer.flush().unwrap();
    let (_, messages) = block_on(f.reader.load_session(sid)).unwrap();
    assert_eq!(messages.len(), orders.len());
    for m in &messages {
        let payload: serde_json::Value =
            serde_json::from_str(m.tool_payload_json.as_deref().unwrap()).unwrap();
        assert_eq!(payload["keep"], 1);
        assert_eq!(payload[TREE_PRINT_KEY], "print");
        assert_eq!(payload[BACKGROUND_END_KEY], "completed");
        assert_eq!(payload[CHECK_BRANCH_KEY], "feature/x");
    }
}

#[test]
fn check_runs_upsert_by_command_and_load_oldest_first() {
    let f = Fixture::new();
    let sid = f.add_session("runs", 0);
    let other = f.add_session("other", 0);
    let t = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
    let mut build = local_run(
        sid,
        "r2",
        "cargo build",
        None,
        "built",
        t + Duration::seconds(5),
        None,
    );
    build.output_cut = true;
    f.writer
        .send(WriteOp::SaveCheckRun(local_run(
            sid,
            "r1",
            "cargo test",
            Some(0),
            "ok",
            t,
            Some("a:b"),
        )))
        .unwrap();
    f.writer.send(WriteOp::SaveCheckRun(build.clone())).unwrap();
    f.writer
        .send(WriteOp::SaveCheckRun(local_run(
            other,
            "o1",
            "cargo test",
            Some(1),
            "fail",
            t + Duration::seconds(1),
            None,
        )))
        .unwrap();
    f.writer.flush().unwrap();
    let got = block_on(f.reader.check_runs(sid)).unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].id, "r1");
    assert_eq!(got[0].tree_print.as_deref(), Some("a:b"));
    assert!(!got[0].output_cut);
    assert_eq!(got[1], build);
    assert!(got[1].output_cut);

    let replaced = local_run(
        sid,
        "r3",
        "cargo test",
        Some(1),
        "failed again",
        t + Duration::seconds(10),
        Some("c:d"),
    );
    f.writer
        .send(WriteOp::SaveCheckRun(replaced.clone()))
        .unwrap();
    f.writer.flush().unwrap();
    let got = block_on(f.reader.check_runs(sid)).unwrap();
    assert_eq!(got.len(), 2, "a second run of a command replaces the first");
    assert_eq!(got[0], build, "ordered by started_at ascending");
    assert_eq!(got[1], replaced);
    assert_eq!(block_on(f.reader.check_runs(other)).unwrap().len(), 1);
}

#[test]
fn deleting_a_session_cascades_its_check_runs() {
    let f = Fixture::new();
    let sid = f.add_session("delete me", 0);
    let keep = f.add_session("keep", 0);
    f.writer
        .send(WriteOp::SaveCheckRun(local_run(
            sid,
            "r1",
            "cargo test",
            Some(0),
            "ok",
            f.base,
            None,
        )))
        .unwrap();
    f.writer
        .send(WriteOp::SaveCheckRun(local_run(
            keep,
            "r2",
            "cargo test",
            Some(0),
            "ok",
            f.base,
            None,
        )))
        .unwrap();
    f.writer.flush().unwrap();
    f.writer.send(WriteOp::DeleteSession(sid)).unwrap();
    f.writer.flush().unwrap();
    assert!(block_on(f.reader.check_runs(sid)).unwrap().is_empty());
    assert_eq!(block_on(f.reader.check_runs(keep)).unwrap().len(), 1);
    let conn = rusqlite::Connection::open(&f.path).unwrap();
    let left: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM check_runs WHERE session_id = ?1",
            [sid.0.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 0);
}

#[test]
fn truncating_messages_clears_the_sessions_check_runs() {
    let f = Fixture::new();
    let sid = f.add_session("rewind", 0);
    let keep = f.add_session("keep", 0);
    f.add_message(sid, 1, Role::User, "first");
    f.writer
        .send(WriteOp::SaveCheckRun(local_run(
            sid,
            "r1",
            "cargo test",
            Some(0),
            "ok",
            f.base,
            None,
        )))
        .unwrap();
    f.writer
        .send(WriteOp::SaveCheckRun(local_run(
            keep,
            "r2",
            "cargo test",
            Some(0),
            "ok",
            f.base,
            None,
        )))
        .unwrap();
    f.writer.flush().unwrap();
    f.writer
        .send(WriteOp::TruncateSessionMessages {
            session_id: sid,
            from_seq: 1,
        })
        .unwrap();
    f.writer.flush().unwrap();
    assert!(block_on(f.reader.check_runs(sid)).unwrap().is_empty());
    assert_eq!(block_on(f.reader.check_runs(keep)).unwrap().len(), 1);
}

#[test]
fn delete_session_removes_row_messages_and_search_rows() {
    let f = Fixture::new();
    let id = f.add_session("Alpha topic", 1);
    let other = f.add_session("Alpha keeper", 2);
    f.add_message(id, 1, Role::User, "gamma body");
    f.add_message(other, 1, Role::User, "gamma stays");
    assert_eq!(f.titles("gamma").len(), 2);
    f.writer.send(WriteOp::DeleteSession(id)).unwrap();
    f.writer.flush().unwrap();
    assert!(block_on(f.reader.load_session(id)).is_err());
    assert_eq!(f.titles("gamma"), vec!["Alpha keeper".to_string()]);
    assert!(f.titles("alpha topic").is_empty());
    assert_eq!(block_on(f.reader.max_seq(id)).unwrap(), 0);
    let conn = rusqlite::Connection::open(&f.path).unwrap();
    let left: i64 = conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM messages WHERE session_id = ?1)
                  + (SELECT COUNT(*) FROM search_index WHERE session_id = ?1)",
            [id.0.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 0);
}

#[test]
fn insert_session_with_messages_is_one_transaction_with_search_rows() {
    let f = Fixture::new();
    let s = session(f.ws, "Fork: origin", f.base);
    let id = s.id;
    let mut call = message(id, 2, Role::ToolCall, "");
    call.tool_name = Some("Read".into());
    let messages = vec![
        message(id, 1, Role::User, "pelican question"),
        call,
        message(id, 3, Role::Assistant, "heron answer"),
    ];
    f.writer
        .send(WriteOp::InsertSessionWithMessages {
            session: s,
            messages: messages.clone(),
        })
        .unwrap();
    f.writer.flush().unwrap();
    let (row, got) = block_on(f.reader.load_session(id)).unwrap();
    assert_eq!(row.title, "Fork: origin");
    assert_eq!(row.preview_snippet, "heron answer");
    assert_eq!(got.len(), 3);
    assert_eq!(got[1].tool_name.as_deref(), Some("Read"));
    assert_eq!(block_on(f.reader.max_seq(id)).unwrap(), 3);
    // The triggers index the title and the user/assistant text only.
    assert_eq!(f.titles("pelican"), vec!["Fork: origin".to_string()]);
    assert_eq!(f.titles("heron"), vec!["Fork: origin".to_string()]);
    assert_eq!(f.titles("origin"), vec!["Fork: origin".to_string()]);

    // A failing message (duplicate seq) leaves neither the session nor any message behind.
    let bad = session(f.ws, "Half copy", f.base);
    let bad_id = bad.id;
    f.writer
        .send(WriteOp::InsertSessionWithMessages {
            session: bad,
            messages: vec![
                message(bad_id, 1, Role::User, "narwhal one"),
                message(bad_id, 1, Role::User, "narwhal two"),
            ],
        })
        .unwrap();
    f.writer.flush().unwrap();
    assert!(block_on(f.reader.load_session(bad_id)).is_err());
    assert!(f.titles("narwhal").is_empty());
    assert!(f.titles("half copy").is_empty());
    let conn = rusqlite::Connection::open(&f.path).unwrap();
    let left: i64 = conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM messages WHERE session_id = ?1)
                  + (SELECT COUNT(*) FROM search_index WHERE session_id = ?1)",
            [bad_id.0.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 0);
}

#[test]
fn load_session_roundtrip_and_max_seq() {
    let f = Fixture::new();
    let id = f.add_session("Round trip", 1);
    f.writer.flush().unwrap();
    assert_eq!(block_on(f.reader.max_seq(id)).unwrap(), 0);

    let mut m = message(id, 1, Role::ToolCall, "Edit");
    m.tool_name = Some("Edit".into());
    m.tool_use_id = Some("toolu_1".into());
    m.tool_payload_json = Some("{\"a\":1}".into());
    m.thinking_text = Some("hmm".into());
    m.is_error = true;
    m.provider_id = Some(ProviderId::Antigravity);
    m.starts_turn = true;
    f.writer.send(WriteOp::InsertMessage(m.clone())).unwrap();
    f.add_message(id, 2, Role::User, "second");
    f.writer.flush().unwrap();

    let (s, msgs) = block_on(f.reader.load_session(id)).unwrap();
    assert_eq!(s.title, "Round trip");
    assert_eq!(s.provider_id, ProviderId::Claude);
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0], m_roundtrip(&m, &msgs[0]));
    assert_eq!(msgs[1].seq, 2);
    assert_eq!(msgs[1].provider_id, None);
    assert_eq!(block_on(f.reader.max_seq(id)).unwrap(), 2);

    let missing = block_on(f.reader.load_session(SessionId::new()));
    assert!(matches!(missing, Err(xade_store::StoreError::NotFound)));
}

/// Timestamps round-trip at microsecond precision; compare everything else exactly.
fn m_roundtrip(sent: &Message, got: &Message) -> Message {
    assert!((sent.created_at - got.created_at).abs() < Duration::milliseconds(1));
    Message {
        created_at: got.created_at,
        ..sent.clone()
    }
}

#[test]
fn last_model_choice_carries_model_effort_and_auto() {
    let f = Fixture::new();
    f.writer.flush().unwrap();
    assert!(block_on(f.reader.last_model_choice(ProviderId::Claude))
        .unwrap()
        .is_none());
    let id = f.add_session("Last", 5);
    f.writer
        .send(WriteOp::UpdateSession {
            id,
            title: None,
            provider_session_id: None,
            model_id: Some("opus".into()),
            effort: Some(Effort::High),
            auto_mode: Some(true),
            checks_enabled: None,
            checks_announced: None,
            instructed_session: None,
            preview_snippet: None,
            usage: None,
        })
        .unwrap();
    f.writer.flush().unwrap();
    let last = block_on(f.reader.last_model_choice(ProviderId::Claude)).unwrap();
    assert_eq!(last, Some(("opus".to_string(), Effort::High, true)));
}

/// Inserts an Xade Code session of `provider` with `model`, `age` seconds old.
fn add_provider_session(f: &Fixture, provider: ProviderId, model: &str, age: i64) -> SessionId {
    let mut s = session(f.ws, "p", f.base - Duration::seconds(age));
    s.provider_id = provider;
    s.model_id = model.into();
    s.effort = Effort::Low;
    let id = s.id;
    f.writer.send(WriteOp::InsertSession(s)).unwrap();
    id
}

#[test]
fn last_model_choice_and_last_provider_are_per_provider() {
    let f = Fixture::new();
    f.writer.flush().unwrap();
    assert!(block_on(f.reader.last_provider()).unwrap().is_none());
    add_provider_session(&f, ProviderId::Claude, "opus", 30);
    add_provider_session(&f, ProviderId::Antigravity, "gemini-4-neon", 10);
    f.writer.flush().unwrap();
    let choice = |p| block_on(f.reader.last_model_choice(p)).unwrap();
    let claude = choice(ProviderId::Claude).unwrap();
    assert_eq!(claude.0, "opus", "a Gemini model never reaches claude");
    let agy = choice(ProviderId::Antigravity).unwrap();
    assert_eq!((agy.0.as_str(), agy.1), ("gemini-4-neon", Effort::Low));
    assert_eq!(
        block_on(f.reader.last_provider()).unwrap(),
        Some(ProviderId::Antigravity),
        "the newest Xade Code session decides"
    );
    // A provider with no session has no choice; another provider's session never stands in.
    let g = Fixture::new();
    add_provider_session(&g, ProviderId::Claude, "opus", 5);
    g.writer.flush().unwrap();
    assert!(
        block_on(g.reader.last_model_choice(ProviderId::Antigravity))
            .unwrap()
            .is_none()
    );
    assert_eq!(
        block_on(g.reader.last_provider()).unwrap(),
        Some(ProviderId::Claude)
    );
}

#[test]
fn last_teams_gives_each_workspace_its_latest_team() {
    use xade_core::{MultiSession, MultiSessionId};
    let f = Fixture::new();
    f.writer.flush().unwrap();
    assert!(block_on(f.reader.last_teams()).unwrap().is_empty());
    let (older, newer) = (xade_core::TeamId::new(), xade_core::TeamId::new());
    let now = OffsetDateTime::now_utc();
    for (team, age) in [(Some(newer), 10), (Some(older), 30), (None, 1)] {
        let at = now - time::Duration::minutes(age);
        let id = MultiSessionId::new();
        let mut member = session(f.ws, "opus", at);
        member.multi_session_id = Some(id);
        member.agent_handle = Some("opus".into());
        f.writer
            .send(WriteOp::InsertMultiSession {
                multi: MultiSession {
                    id,
                    workspace_id: f.ws,
                    title: String::new(),
                    preview_snippet: String::new(),
                    created_at: at,
                    updated_at: at,
                    team_id: team,
                    archived: false,
                    roles: Vec::new(),
                    style: None,
                    inline_instructions: None,
                },
                members: vec![member],
            })
            .unwrap();
    }
    f.writer.flush().unwrap();
    assert_eq!(
        block_on(f.reader.last_teams()).unwrap(),
        [(f.ws, newer)],
        "a newer one-off does not count"
    );
}

/// A provider added later shares the table: it round-trips and keeps to its own choices.
#[test]
fn opencode_sessions_round_trip_beside_the_other_providers() {
    let f = Fixture::new();
    add_provider_session(&f, ProviderId::Claude, "opus", 30);
    add_provider_session(&f, ProviderId::Codex, "gpt-6-luna", 20);
    let id = add_provider_session(&f, ProviderId::OpenCode, "opencode-go/glm-5.3-flash", 10);
    f.writer.flush().unwrap();
    let (loaded, _) = block_on(f.reader.load_session(id)).unwrap();
    assert_eq!(loaded.provider_id, ProviderId::OpenCode);
    let choice = |p| block_on(f.reader.last_model_choice(p)).unwrap().unwrap().0;
    assert_eq!(choice(ProviderId::OpenCode), "opencode-go/glm-5.3-flash");
    assert_eq!(choice(ProviderId::Claude), "opus");
    assert_eq!(choice(ProviderId::Codex), "gpt-6-luna");
    assert_eq!(
        block_on(f.reader.last_provider()).unwrap(),
        Some(ProviderId::OpenCode)
    );
    let stored: String = rusqlite::Connection::open(&f.path)
        .unwrap()
        .query_row(
            "SELECT provider_id FROM sessions WHERE id = ?1",
            [id.0.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stored, "opencode");
}

/// Grok shares the table too: it round-trips and keeps to its own choices.
#[test]
fn grok_sessions_round_trip_beside_the_other_providers() {
    let f = Fixture::new();
    add_provider_session(&f, ProviderId::Claude, "opus", 30);
    add_provider_session(&f, ProviderId::Codex, "gpt-6-luna", 20);
    let id = add_provider_session(&f, ProviderId::Grok, "grok-4.5", 10);
    f.writer.flush().unwrap();
    let (loaded, _) = block_on(f.reader.load_session(id)).unwrap();
    assert_eq!(loaded.provider_id, ProviderId::Grok);
    let choice = |p| block_on(f.reader.last_model_choice(p)).unwrap().unwrap().0;
    assert_eq!(choice(ProviderId::Grok), "grok-4.5");
    assert_eq!(choice(ProviderId::Claude), "opus");
    assert_eq!(choice(ProviderId::Codex), "gpt-6-luna");
    assert_eq!(
        block_on(f.reader.last_provider()).unwrap(),
        Some(ProviderId::Grok)
    );
    let stored: String = rusqlite::Connection::open(&f.path)
        .unwrap()
        .query_row(
            "SELECT provider_id FROM sessions WHERE id = ?1",
            [id.0.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stored, "grok");
}

/// Copilot shares the table too: it round-trips and keeps to its own choices.
#[test]
fn copilot_sessions_round_trip_beside_the_other_providers() {
    let f = Fixture::new();
    add_provider_session(&f, ProviderId::Claude, "opus", 30);
    add_provider_session(&f, ProviderId::Grok, "grok-4.5", 20);
    let id = add_provider_session(&f, ProviderId::Copilot, "auto", 10);
    f.writer.flush().unwrap();
    let (loaded, _) = block_on(f.reader.load_session(id)).unwrap();
    assert_eq!(loaded.provider_id, ProviderId::Copilot);
    let choice = |p| block_on(f.reader.last_model_choice(p)).unwrap().unwrap().0;
    assert_eq!(choice(ProviderId::Copilot), "auto");
    assert_eq!(choice(ProviderId::Grok), "grok-4.5");
    assert_eq!(choice(ProviderId::Claude), "opus");
    assert_eq!(
        block_on(f.reader.last_provider()).unwrap(),
        Some(ProviderId::Copilot)
    );
    let stored: String = rusqlite::Connection::open(&f.path)
        .unwrap()
        .query_row(
            "SELECT provider_id FROM sessions WHERE id = ?1",
            [id.0.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stored, "copilot");
}

/// Local shares the table too: it round-trips as "local" and keeps to its own choices.
#[test]
fn local_sessions_round_trip_beside_the_other_providers() {
    let f = Fixture::new();
    add_provider_session(&f, ProviderId::Copilot, "auto", 20);
    let id = add_provider_session(&f, ProviderId::Local, "local/inkling-2-mini", 10);
    f.writer.flush().unwrap();
    let (loaded, _) = block_on(f.reader.load_session(id)).unwrap();
    assert_eq!(loaded.provider_id, ProviderId::Local);
    let choice = |p| block_on(f.reader.last_model_choice(p)).unwrap().unwrap().0;
    assert_eq!(choice(ProviderId::Local), "local/inkling-2-mini");
    assert_eq!(choice(ProviderId::Copilot), "auto");
    assert_eq!(
        block_on(f.reader.last_provider()).unwrap(),
        Some(ProviderId::Local)
    );
    let stored: String = rusqlite::Connection::open(&f.path)
        .unwrap()
        .query_row(
            "SELECT provider_id FROM sessions WHERE id = ?1",
            [id.0.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stored, "local");
}

#[test]
fn cards_and_search_carry_their_provider() {
    let f = Fixture::new();
    add_provider_session(&f, ProviderId::Claude, "opus", 30);
    add_provider_session(&f, ProviderId::Antigravity, "gemini-4-neon", 10);
    f.writer.flush().unwrap();
    let page = block_on(f.reader.list_sessions(None, None, 0, 10)).unwrap();
    let ids: Vec<_> = page.items.iter().map(|c| c.provider_id).collect();
    assert_eq!(ids, vec![ProviderId::Antigravity, ProviderId::Claude]);
    let found = f.search(None, "p");
    assert!(found
        .items
        .iter()
        .any(|c| c.provider_id == ProviderId::Antigravity));
}

#[test]
fn update_session_and_usage_accumulate() {
    let f = Fixture::new();
    let id = f.add_session("Usage", 5);
    f.add_message(id, 1, Role::User, "x".repeat(1000).as_str());
    f.writer
        .send(WriteOp::UpdateSession {
            id,
            title: None,
            provider_session_id: Some("prov-1".into()),
            model_id: Some("opus".into()),
            effort: Some(Effort::XHigh),
            auto_mode: Some(true),
            checks_enabled: None,
            checks_announced: None,
            instructed_session: None,
            preview_snippet: None,
            usage: None,
        })
        .unwrap();
    let turn = |ctx, inp, cost_usd| UsageTotals {
        context_tokens_used: ctx,
        context_window_max: 200_000,
        input_tokens: inp,
        output_tokens: 2,
        cache_read_tokens: 3,
        cost_usd,
    };
    for (ctx, inp, cost) in [(10, 1, 0.25), (40, 10, 0.5)] {
        f.writer
            .send(WriteOp::ApplyTurnUsage {
                session_id: id,
                turn: turn(ctx, inp, cost),
            })
            .unwrap();
    }
    f.writer.flush().unwrap();
    let (s, _) = block_on(f.reader.load_session(id)).unwrap();
    assert_eq!(s.provider_session_id.as_deref(), Some("prov-1"));
    assert_eq!(s.model_id, "opus");
    assert_eq!(s.effort, Effort::XHigh);
    assert!(s.auto_mode);
    assert_eq!(s.title, "Usage", "None fields are left unchanged");
    assert_eq!(s.preview_snippet.chars().count(), 800);
    assert_eq!(s.usage.input_tokens, 11);
    assert_eq!(s.usage.output_tokens, 4);
    assert_eq!(s.usage.cost_usd, 0.5);
    assert_eq!(s.usage.context_tokens_used, 40);
    assert!(s.updated_at > s.created_at);
}

#[test]
fn bad_ops_are_logged_not_fatal() {
    let f = Fixture::new();
    let id = f.add_session("Dup", 1);
    f.add_message(id, 1, Role::User, "one");
    f.add_message(id, 1, Role::User, "duplicate seq");
    f.add_message(SessionId::new(), 1, Role::User, "orphan");
    f.add_session("Still alive", 0);
    f.writer.flush().unwrap();
    let all = block_on(f.reader.list_sessions(None, None, 0, 24)).unwrap();
    assert_eq!(all.total, 2);
}

#[test]
fn writer_thread_stops_when_handles_drop() {
    let f = Fixture::new();
    let clone = f.writer.clone();
    drop(f.writer);
    clone.flush().unwrap();
}

#[test]
fn concurrent_writes_and_reads_never_hit_busy() {
    let f = Fixture::new();
    let id = f.add_session("Busy", 0);
    f.writer.flush().unwrap();

    let writer = f.writer.clone();
    let producer = thread::spawn(move || {
        for seq in 1..=1000 {
            writer
                .send(WriteOp::InsertMessage(message(
                    id,
                    seq,
                    Role::Assistant,
                    &format!("streamed block number {seq}"),
                )))
                .unwrap();
        }
        writer.flush().unwrap();
    });

    let mut errors = Vec::new();
    let mut loops = 0;
    block_on(async {
        while !producer.is_finished() || loops < 5 {
            loops += 1;
            if let Err(e) = f.reader.list_sessions(None, None, 0, 24).await {
                errors.push(e.to_string());
            }
            if let Err(e) = f.reader.search(None, None, "streamed".into(), 0, 24).await {
                errors.push(e.to_string());
            }
        }
    });
    producer.join().unwrap();
    assert!(errors.is_empty(), "reader errors: {errors:?}");
    assert_eq!(block_on(f.reader.max_seq(id)).unwrap(), 1000);
    let (_, msgs) = block_on(f.reader.load_session(id)).unwrap();
    assert_eq!(msgs.len(), 1000);
}

fn import_op(
    f: &Fixture,
    psid: &str,
    title: &str,
    texts: &[&str],
    age: i64,
) -> (SessionId, WriteOp) {
    let mut s = session(WorkspaceId::new(), title, f.base - Duration::seconds(age));
    s.provider_session_id = Some(psid.into());
    s.origin = SessionOrigin::ClaudeCode;
    s.usage.input_tokens = 7;
    let messages = texts
        .iter()
        .enumerate()
        .map(|(i, t)| message(s.id, i as i64 + 1, Role::User, t))
        .collect();
    let id = s.id;
    (
        id,
        WriteOp::ImportSession {
            session: s,
            messages,
            workspace_root: "/tmp/imported".into(),
        },
    )
}

#[test]
fn workspaces_are_open_only_when_added_or_touched_and_close_on_request() {
    let f = Fixture::new();
    let open = |f: &Fixture| -> Vec<bool> {
        f.writer.flush().unwrap();
        block_on(f.reader.list_workspaces())
            .unwrap()
            .into_iter()
            .map(|w| w.is_open)
            .collect()
    };
    // Import brings in a closed workspace.
    let (_, op) = import_op(&f, "p1", "t", &["x"], 1);
    f.writer.send(op).unwrap();
    let list = {
        f.writer.flush().unwrap();
        block_on(f.reader.list_workspaces()).unwrap()
    };
    let imported = list
        .iter()
        .find(|w| w.root_path.ends_with("imported"))
        .unwrap()
        .id;
    assert_eq!(list.iter().filter(|w| w.is_open).count(), 0);

    // Opening a session in it lists it; closing removes it and keeps the sessions.
    f.writer.send(WriteOp::TouchWorkspace(imported)).unwrap();
    assert_eq!(open(&f).into_iter().filter(|o| *o).count(), 1);
    f.writer.send(WriteOp::CloseWorkspace(imported)).unwrap();
    assert!(open(&f).iter().all(|o| !o));
    assert_eq!(
        block_on(f.reader.list_sessions(None, None, 0, 24))
            .unwrap()
            .total,
        1
    );

    // Re-importing never reopens it.
    let (_, op) = import_op(&f, "p1", "t2", &["y"], 0);
    f.writer.send(op).unwrap();
    assert!(open(&f).iter().all(|o| !o));
}

#[test]
fn migration_v2_adds_origin_quota_and_unique_provider_session() {
    let f = Fixture::new();
    let a = f.add_session("a", 0);
    f.writer.flush().unwrap();
    let (s, _) = block_on(f.reader.load_session(a)).unwrap();
    assert_eq!(s.origin, SessionOrigin::Xade);
    let mut dup = session(f.ws, "dup1", f.base);
    dup.provider_session_id = Some("same".into());
    let mut dup2 = session(f.ws, "dup2", f.base);
    dup2.provider_session_id = Some("same".into());
    f.writer.send(WriteOp::InsertSession(dup)).unwrap();
    f.writer.send(WriteOp::InsertSession(dup2)).unwrap();
    f.writer.flush().unwrap();
    // The second insert violates the unique index and is dropped (logged, not fatal).
    assert_eq!(
        block_on(f.reader.list_sessions(None, None, 0, 24))
            .unwrap()
            .total,
        2
    );
}

#[test]
fn origin_filter_applies_to_list_and_search() {
    let f = Fixture::new();
    f.add_session("deploy from xade", 5);
    let (_, op) = import_op(&f, "p1", "deploy from claude code", &["hello"], 1);
    f.writer.send(op).unwrap();
    f.writer.flush().unwrap();
    let list = |o| block_on(f.reader.list_sessions(None, o, 0, 24)).unwrap();
    assert_eq!(list(None).total, 2);
    let cc = list(Some(SessionOrigin::ClaudeCode));
    assert_eq!(cc.items.len(), 1);
    assert_eq!(cc.items[0].origin, SessionOrigin::ClaudeCode);
    assert_eq!(
        list(Some(SessionOrigin::Xade)).items[0].title,
        "deploy from xade"
    );
    for q in ["deploy", "de", "hello"] {
        let search = |o| block_on(f.reader.search(None, o, q.into(), 0, 24)).unwrap();
        assert!(search(None).total >= 1, "{q}");
        assert!(search(Some(SessionOrigin::Xade))
            .items
            .iter()
            .all(|c| c.origin == SessionOrigin::Xade));
        assert!(search(Some(SessionOrigin::ClaudeCode))
            .items
            .iter()
            .all(|c| c.origin == SessionOrigin::ClaudeCode));
    }
    let hello = block_on(
        f.reader
            .search(None, Some(SessionOrigin::Xade), "hello".into(), 0, 24),
    )
    .unwrap();
    assert_eq!(hello.total, 0);
}

#[test]
fn quota_upsert_keeps_last_window_per_kind() {
    let f = Fixture::new();
    assert!(block_on(f.reader.load_quota()).unwrap().is_empty());
    let reset = f.base + Duration::hours(2);
    let q = |kind, pct, resets_at| {
        WriteOp::UpsertQuota(QuotaWindow {
            kind,
            utilization_pct: pct,
            resets_at,
        })
    };
    f.writer
        .send(q(QuotaKind::FiveHour, 10.0, Some(reset)))
        .unwrap();
    f.writer.send(q(QuotaKind::SevenDay, 20.0, None)).unwrap();
    f.writer
        .send(q(QuotaKind::FiveHour, 55.5, Some(reset)))
        .unwrap();
    f.writer.flush().unwrap();
    let got = block_on(f.reader.load_quota()).unwrap();
    assert_eq!(got.len(), 2);
    let five = got.iter().find(|w| w.kind == QuotaKind::FiveHour).unwrap();
    assert_eq!(five.utilization_pct, 55.5);
    assert_eq!(
        five.resets_at.unwrap().unix_timestamp(),
        reset.unix_timestamp()
    );
    let seven = got.iter().find(|w| w.kind == QuotaKind::SevenDay).unwrap();
    assert_eq!((seven.utilization_pct, seven.resets_at), (20.0, None));
}

#[test]
fn import_inserts_then_replaces_messages_and_search_rows() {
    let f = Fixture::new();
    let (id, op) = import_op(
        &f,
        "p1",
        "first title",
        &["alpha question", "beta question"],
        10,
    );
    f.writer.send(op).unwrap();
    f.writer.flush().unwrap();
    let (s, msgs) = block_on(f.reader.load_session(id)).unwrap();
    assert_eq!(
        (s.origin, s.usage.input_tokens),
        (SessionOrigin::ClaudeCode, 7)
    );
    assert_eq!(msgs.len(), 2);
    assert_eq!(s.preview_snippet, "beta question");
    let ws = block_on(f.reader.list_workspaces()).unwrap();
    let imported = ws
        .iter()
        .find(|w| w.root_path.ends_with("imported"))
        .unwrap();
    assert_eq!(
        (imported.display_name.as_str(), s.workspace_id),
        ("imported", imported.id)
    );
    assert_eq!(f.titles("alpha question"), ["first title"]);

    // Re-import with a new id in the op: the stored id is kept, messages are replaced.
    let (_, op) = import_op(&f, "p1", "second title", &["gamma question"], 1);
    if let WriteOp::ImportSession { session, .. } = &op {
        assert_ne!(session.id, id);
    }
    f.writer.send(op).unwrap();
    f.writer.flush().unwrap();
    let (s, msgs) = block_on(f.reader.load_session(id)).unwrap();
    assert_eq!(s.title, "second title");
    assert_eq!(msgs.len(), 1);
    assert_eq!(
        block_on(f.reader.list_sessions(None, None, 0, 24))
            .unwrap()
            .total,
        1
    );
    assert_eq!(f.titles("gamma question"), ["second title"]);
    assert!(
        f.titles("alpha question").is_empty(),
        "stale search rows were removed"
    );
    let ws = block_on(f.reader.list_workspaces()).unwrap();
    assert_eq!(
        ws.iter()
            .filter(|w| w.root_path.ends_with("imported"))
            .count(),
        1
    );
}

#[test]
fn import_never_touches_xade_origin_and_keeps_local_fields() {
    let f = Fixture::new();
    let mut own = session(f.ws, "mine", f.base);
    own.provider_session_id = Some("shared".into());
    let own_id = own.id;
    f.writer.send(WriteOp::InsertSession(own)).unwrap();
    let (_, op) = import_op(&f, "shared", "overwrite attempt", &["x"], 0);
    f.writer.send(op).unwrap();
    f.writer.flush().unwrap();
    let (s, msgs) = block_on(f.reader.load_session(own_id)).unwrap();
    assert_eq!(
        (s.title.as_str(), s.origin, msgs.len()),
        ("mine", SessionOrigin::Xade, 0)
    );
    assert_eq!(
        block_on(f.reader.list_sessions(None, None, 0, 24))
            .unwrap()
            .total,
        1
    );

    // Imported rows keep effort, cost and a known context max across updates.
    let (id, op) = import_op(&f, "other", "t", &["x"], 5);
    f.writer.send(op).unwrap();
    // The first total only says where Xade Code starts counting.
    for cost_usd in [1.0, 2.5] {
        f.writer
            .send(WriteOp::ApplyTurnUsage {
                session_id: id,
                turn: UsageTotals {
                    cost_usd,
                    context_window_max: 1000,
                    ..Default::default()
                },
            })
            .unwrap();
    }
    f.writer
        .send(WriteOp::UpdateSession {
            id,
            title: None,
            provider_session_id: None,
            model_id: None,
            effort: Some(Effort::High),
            auto_mode: None,
            checks_enabled: None,
            checks_announced: None,
            instructed_session: None,
            preview_snippet: None,
            usage: None,
        })
        .unwrap();
    let (_, op) = import_op(&f, "other", "t2", &["y"], 0);
    f.writer.send(op).unwrap();
    f.writer.flush().unwrap();
    let (s, _) = block_on(f.reader.load_session(id)).unwrap();
    assert_eq!(
        (
            s.title.as_str(),
            s.effort,
            s.usage.cost_usd,
            s.usage.context_window_max
        ),
        ("t2", Effort::High, 1.5, 1000)
    );
    let idx = block_on(f.reader.import_index(ProviderId::Claude)).unwrap();
    assert_eq!(idx["shared"].id, own_id);
    assert_eq!(idx["shared"].origin, SessionOrigin::Xade);
    assert_eq!(idx["other"].origin, SessionOrigin::ClaudeCode);
}

#[test]
fn prune_removes_throwaway_imports_and_empty_workspaces_only() {
    let f = Fixture::new();
    let real = env!("CARGO_MANIFEST_DIR");
    let mut keep_ws = workspace(WorkspaceId::new(), real);
    keep_ws.display_name = "real".into();
    let keep_id = keep_ws.id;
    f.writer.send(WriteOp::UpsertWorkspace(keep_ws)).unwrap();
    // A user-added workspace that exists outside temp and has no sessions stays.
    let user_ws = workspace(WorkspaceId::new(), &format!("{real}/src"));
    f.writer.send(WriteOp::UpsertWorkspace(user_ws)).unwrap();
    // An empty workspace in temp, and one that no longer exists, both go.
    f.writer
        .send(WriteOp::UpsertWorkspace(workspace(
            WorkspaceId::new(),
            "/tmp/empty-ws",
        )))
        .unwrap();
    f.writer
        .send(WriteOp::UpsertWorkspace(workspace(
            WorkspaceId::new(),
            "/definitely/not/here",
        )))
        .unwrap();
    // Imported session in temp (pruned), imported session in a real dir (kept),
    // Xade-origin session in temp (kept, so its workspace stays).
    let (junk_id, junk_op) = import_op(&f, "junk", "junk title", &["junk body"], 10);
    f.writer.send(junk_op).unwrap();
    let mut good = session(keep_id, "good title", f.base);
    good.provider_session_id = Some("good".into());
    good.origin = SessionOrigin::ClaudeCode;
    let good_id = good.id;
    f.writer.send(WriteOp::InsertSession(good)).unwrap();
    let own_id = f.add_session("own title", 5);
    f.add_message(junk_id, 2, Role::User, "junk body two");
    f.writer.flush().unwrap();
    assert_eq!(f.titles("junk").len(), 1);

    let (tx, rx) = std::sync::mpsc::channel();
    f.writer.send(WriteOp::PruneThrowaway(tx)).unwrap();
    f.writer.flush().unwrap();
    let counts = rx.recv().unwrap();
    assert_eq!(
        (counts.sessions, counts.workspaces),
        (1, 3),
        "junk session; its workspace, the empty temp one and the missing one"
    );
    assert!(f.titles("junk").is_empty(), "search rows are gone");
    assert!(block_on(f.reader.load_session(junk_id)).is_err());
    assert!(block_on(f.reader.load_session(good_id)).is_ok());
    assert!(block_on(f.reader.load_session(own_id)).is_ok());
    let roots: Vec<String> = block_on(f.reader.list_workspaces())
        .unwrap()
        .into_iter()
        .map(|w| w.root_path.to_string_lossy().into_owned())
        .collect();
    assert_eq!(roots.len(), 3, "{roots:?}");
    assert!(roots.contains(&"/tmp/project".to_string()));
    assert!(roots.contains(&real.to_string()));
    assert!(roots.contains(&format!("{real}/src")));

    // Second run is a no-op.
    let (tx, rx) = std::sync::mpsc::channel();
    f.writer.send(WriteOp::PruneThrowaway(tx)).unwrap();
    f.writer.flush().unwrap();
    assert_eq!(rx.recv().unwrap(), xade_store::PruneCounts::default());
}

#[test]
fn codex_origin_round_trips_filters_and_prunes_throwaway() {
    let f = Fixture::new();
    let real_dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();

    let mut codex_real = session(WorkspaceId::new(), "codex real", f.base);
    codex_real.provider_id = ProviderId::Codex;
    codex_real.provider_session_id = Some("cx-real".into());
    codex_real.origin = SessionOrigin::Codex;
    let codex_real_id = codex_real.id;
    f.writer
        .send(WriteOp::ImportSession {
            session: codex_real,
            messages: vec![message(codex_real_id, 1, Role::User, "hi codex")],
            workspace_root: real_dir.path().to_path_buf(),
        })
        .unwrap();

    let mut codex_tmp = session(
        WorkspaceId::new(),
        "codex tmp",
        f.base - Duration::seconds(1),
    );
    codex_tmp.provider_id = ProviderId::Codex;
    codex_tmp.provider_session_id = Some("cx-tmp".into());
    codex_tmp.origin = SessionOrigin::Codex;
    let codex_tmp_id = codex_tmp.id;
    f.writer
        .send(WriteOp::ImportSession {
            session: codex_tmp,
            messages: vec![message(codex_tmp_id, 1, Role::User, "junk codex")],
            workspace_root: "/tmp/codex-throwaway".into(),
        })
        .unwrap();

    let (_, cc_op) = import_op(&f, "cc-1", "claude imported", &["hi claude"], 2);
    f.writer.send(cc_op).unwrap();
    f.writer.flush().unwrap();

    let (loaded, _) = block_on(f.reader.load_session(codex_real_id)).unwrap();
    assert_eq!(loaded.origin, SessionOrigin::Codex);
    assert_eq!(loaded.provider_id, ProviderId::Codex);

    let codex_cards = block_on(
        f.reader
            .list_sessions(None, Some(SessionOrigin::Codex), 0, 24),
    )
    .unwrap();
    assert_eq!(codex_cards.total, 2);
    assert!(codex_cards
        .items
        .iter()
        .all(|c| c.origin == SessionOrigin::Codex));

    let cc_cards = block_on(
        f.reader
            .list_sessions(None, Some(SessionOrigin::ClaudeCode), 0, 24),
    )
    .unwrap();
    assert_eq!(cc_cards.total, 1);
    assert_eq!(cc_cards.items[0].origin, SessionOrigin::ClaudeCode);

    // PruneThrowaway removes both throwaway ClaudeCode and throwaway Codex imports, keeping real.
    let (tx, rx) = std::sync::mpsc::channel();
    f.writer.send(WriteOp::PruneThrowaway(tx)).unwrap();
    f.writer.flush().unwrap();
    let counts = rx.recv().unwrap();
    assert_eq!(counts.sessions, 2);
    assert!(block_on(f.reader.load_session(codex_tmp_id)).is_err());
    assert!(block_on(f.reader.load_session(codex_real_id)).is_ok());
}

#[test]
fn a_dead_writer_thread_is_reported_once() {
    let f = Fixture::new();
    assert!(f.writer.take_failure().is_none(), "healthy writer");
    f.writer.send(WriteOp::Poison).unwrap();
    let mut reason = None;
    for _ in 0..200 {
        reason = f.writer.take_failure();
        if reason.is_some() {
            break;
        }
        thread::sleep(std::time::Duration::from_millis(25));
    }
    let reason = reason.expect("writer death reported");
    assert!(reason.contains("forced store writer failure"), "{reason}");
    assert!(f.writer.take_failure().is_none(), "reported once");
    assert!(f.writer.send(WriteOp::TouchWorkspace(f.ws)).is_err());
    assert!(f.writer.flush().is_err());
}

#[test]
fn mark_sent_keeps_the_last_sent_model_and_effort_apart_from_the_current_choice() {
    let f = Fixture::new();
    let id = f.add_session("Sent", 5);
    f.writer
        .send(WriteOp::MarkSent {
            id,
            model_id: "sonnet".into(),
            effort: Effort::Low,
        })
        .unwrap();
    f.writer
        .send(WriteOp::UpdateSession {
            id,
            title: None,
            provider_session_id: None,
            model_id: Some("opus".into()),
            effort: Some(Effort::High),
            auto_mode: None,
            checks_enabled: None,
            checks_announced: None,
            instructed_session: None,
            preview_snippet: None,
            usage: None,
        })
        .unwrap();
    f.writer.flush().unwrap();
    let (s, _) = block_on(f.reader.load_session(id)).unwrap();
    assert_eq!((s.model_id.as_str(), s.effort), ("opus", Effort::High));
    assert_eq!(
        (s.sent_model_id.as_str(), s.sent_effort),
        ("sonnet", Effort::Low)
    );
}

#[test]
fn multi_session_roundtrip_order_search_and_cascade_delete() {
    use xade_core::{MultiSession, MultiSessionId, TeamMessage, TeamMessageKind};
    use xade_store::StoreError;

    let f = Fixture::new();
    let now = OffsetDateTime::now_utc();
    let mid = MultiSessionId::new();
    let multi = MultiSession {
        id: mid,
        workspace_id: f.ws,
        title: "Build Feature X".into(),
        preview_snippet: String::new(),
        created_at: now,
        updated_at: now,
        team_id: Some(xade_core::TeamId::new()),
        archived: false,
        roles: Vec::new(),
        style: None,

        inline_instructions: None,
    };
    let saved_team = multi.team_id;
    let mut m1 = session(f.ws, "opus-1", now);
    m1.provider_id = ProviderId::Claude;
    m1.model_id = "claude-opus-4-6".into();
    m1.provider_session_id = Some("psid-opus".into());
    m1.multi_session_id = Some(mid);
    m1.agent_handle = Some("opus-1".into());

    let mut m2 = session(f.ws, "neon-1", now);
    m2.provider_id = ProviderId::Antigravity;
    m2.model_id = "gemini-4-neon".into();
    m2.multi_session_id = Some(mid);
    m2.agent_handle = Some("neon-1".into());

    let (m1_id, m2_id) = (m1.id, m2.id);
    f.writer
        .send(WriteOp::InsertMultiSession {
            multi,
            members: vec![m1, m2],
        })
        .unwrap();

    // Deliver a broadcast message into m2 with sender attribution.
    let mut delivered = message(m2_id, 1, Role::User, "Implement part B");
    delivered.sender_handle = Some("opus-1".into());
    f.writer.send(WriteOp::InsertMessage(delivered)).unwrap();

    // Append team messages (user + broadcast).
    let tm1 = TeamMessage {
        id: Uuid::new_v4(),
        multi_session_id: mid,
        seq: 1,
        kind: TeamMessageKind::User {
            target: None,
            delivery: None,
        },
        content_text: "Plan Feature X".into(),
        created_at: now,
    };
    let tm2 = TeamMessage {
        id: Uuid::new_v4(),
        multi_session_id: mid,
        seq: 2,
        kind: TeamMessageKind::Broadcast {
            sender_handle: "opus-1".into(),
            sender_provider: ProviderId::Claude,
            targets: vec![],
            delivery: None,
            requested: Vec::new(),
        },
        content_text: "please investigate the flaky telemetry reconnect".into(),
        created_at: now,
    };
    let tm5 = TeamMessage {
        id: Uuid::new_v4(),
        multi_session_id: mid,
        seq: 5,
        kind: TeamMessageKind::Broadcast {
            sender_handle: "neon-1".into(),
            sender_provider: ProviderId::Antigravity,
            targets: vec!["opus-1".into(), "sonnet-1".into()],
            delivery: None,
            requested: Vec::new(),
        },
        content_text: "directed note".into(),
        created_at: now,
    };
    let tm3 = TeamMessage {
        id: Uuid::new_v4(),
        multi_session_id: mid,
        seq: 3,
        kind: TeamMessageKind::User {
            target: Some("opus-1".into()),
            delivery: Some(Delivery::Queued),
        },
        content_text: "queued while busy".into(),
        created_at: now,
    };
    let tm4 = TeamMessage {
        id: Uuid::new_v4(),
        multi_session_id: mid,
        seq: 4,
        kind: TeamMessageKind::User {
            target: None,
            delivery: Some(Delivery::Steered),
        },
        content_text: "steered mid-turn".into(),
        created_at: now,
    };
    f.writer.send(WriteOp::InsertTeamMessage(tm1)).unwrap();
    f.writer.send(WriteOp::InsertTeamMessage(tm2)).unwrap();
    f.writer.send(WriteOp::InsertTeamMessage(tm3)).unwrap();
    f.writer.send(WriteOp::InsertTeamMessage(tm4)).unwrap();
    f.writer.send(WriteOp::InsertTeamMessage(tm5)).unwrap();
    f.writer.flush().unwrap();

    // Load multi-session: member order and sender_handle preserved.
    let loaded_multi = block_on(f.reader.load_multi_session(mid)).unwrap();
    let (loaded, members, team_msgs) = (
        loaded_multi.multi,
        loaded_multi.members,
        loaded_multi.team_messages,
    );
    assert_eq!(loaded.title, "Build Feature X");
    assert_eq!(loaded.team_id, saved_team);
    assert_eq!(members.len(), 2);
    assert_eq!(members[0].0.id, m1_id);
    assert_eq!(members[0].0.agent_handle.as_deref(), Some("opus-1"));
    assert_eq!(members[1].0.id, m2_id);
    assert_eq!(members[1].1[0].sender_handle.as_deref(), Some("opus-1"));
    assert_eq!(team_msgs.len(), 5);
    assert_eq!(block_on(f.reader.max_team_seq(mid)).unwrap(), 5);
    // Directed broadcasts keep their targets; whole-team ones (and older rows) have none.
    let broadcast_targets: Vec<Vec<String>> = team_msgs
        .iter()
        .filter_map(|m| match &m.kind {
            TeamMessageKind::Broadcast { targets, .. } => Some(targets.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        broadcast_targets,
        [vec![], vec!["opus-1".to_string(), "sonnet-1".to_string()]]
    );
    // How a prompt reached busy members is stored with it; older rows carry none.
    let deliveries: Vec<Option<Delivery>> = team_msgs
        .iter()
        .filter_map(|m| match &m.kind {
            TeamMessageKind::User { delivery, .. } => Some(*delivery),
            _ => None,
        })
        .collect();
    assert_eq!(
        deliveries,
        [None, Some(Delivery::Queued), Some(Delivery::Steered)]
    );

    // Home lists ONE card (not the 2 child sessions), hydrated with member badges.
    let listed = block_on(f.reader.list_sessions(Some(f.ws), None, 0, 10)).unwrap();
    assert_eq!(listed.total, 1);
    assert_eq!(listed.items[0].multi_id(), Some(mid));
    assert_eq!(listed.items[0].members.len(), 2);
    assert_eq!(listed.items[0].members[0].handle, "opus-1");
    assert_eq!(listed.items[0].members[1].handle, "neon-1");

    // ClaudeCode origin filter excludes multi-sessions.
    let cc_only =
        block_on(
            f.reader
                .list_sessions(Some(f.ws), Some(SessionOrigin::ClaudeCode), 0, 10),
        )
        .unwrap();
    assert_eq!(cc_only.total, 0);

    // FTS5 finds multi-session by team message text and supplies an excerpt.
    let hits = f.search(Some(f.ws), "telemetry").items;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].multi_id(), Some(mid));
    assert!(
        hits[0].excerpt.as_deref().unwrap().contains("telemetry"),
        "unexpected excerpt: {:?}",
        hits[0].excerpt
    );

    // Child sessions do not affect standalone last_model_choice/last_provider,
    // but DO appear in import_index so Claude Import skips them.
    assert!(block_on(f.reader.last_provider()).unwrap().is_none());
    assert!(block_on(f.reader.last_model_choice(ProviderId::Claude))
        .unwrap()
        .is_none());
    let idx = block_on(f.reader.import_index(ProviderId::Claude)).unwrap();
    assert!(idx.contains_key("psid-opus"));

    // Rename updates title and FTS5.
    f.writer
        .send(WriteOp::UpdateMultiSessionTitle {
            id: mid,
            title: "Renamed Team".into(),
        })
        .unwrap();
    f.writer.flush().unwrap();
    assert_eq!(f.titles("Renamed"), ["Renamed Team"]);

    // The team link changes on its own, without counting as activity.
    let before = block_on(f.reader.load_multi_session(mid)).unwrap().multi;
    for team_id in [None, Some(xade_core::TeamId::new())] {
        f.writer
            .send(WriteOp::SetMultiTeamId { id: mid, team_id })
            .unwrap();
        f.writer.flush().unwrap();
        let linked = block_on(f.reader.load_multi_session(mid)).unwrap().multi;
        assert_eq!(linked.team_id, team_id);
        assert_eq!(linked.updated_at, before.updated_at);
    }

    // Deleting an individual member via DeleteSession is ignored while it belongs to a team.
    f.writer.send(WriteOp::DeleteSession(m1_id)).unwrap();
    f.writer.flush().unwrap();
    assert!(block_on(f.reader.load_session(m1_id)).is_ok());

    // Member rows are not inserted into search_index (only multi_sessions and team_messages are).
    let conn = rusqlite::Connection::open(&f.path).unwrap();
    let member_idx_rows: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM search_index WHERE session_id IN (?1, ?2)",
            rusqlite::params![m1_id.0.to_string(), m2_id.0.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(member_idx_rows, 0);

    // Delete cascades member sessions, messages, team_messages and search rows.
    f.writer.send(WriteOp::DeleteMultiSession(mid)).unwrap();
    f.writer.flush().unwrap();
    assert!(matches!(
        block_on(f.reader.load_multi_session(mid)),
        Err(StoreError::NotFound)
    ));
    assert!(matches!(
        block_on(f.reader.load_session(m1_id)),
        Err(StoreError::NotFound)
    ));
    assert!(matches!(
        block_on(f.reader.load_session(m2_id)),
        Err(StoreError::NotFound)
    ));
    let leftover_search: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM search_index WHERE session_id IN (?1, ?2, ?3)",
            rusqlite::params![mid.0.to_string(), m1_id.0.to_string(), m2_id.0.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    let leftover_team: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM team_messages WHERE multi_session_id = ?1",
            [mid.0.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!((leftover_search, leftover_team), (0, 0));
    assert!(f.search(None, "telemetry").items.is_empty());
}

#[test]
fn member_roles_and_requested_teammates_round_trip_through_store_and_backup() {
    use xade_core::{MemberRole, MultiSession, MultiSessionId, TeamMessage, TeamMessageKind};

    let f = Fixture::new();
    let now = OffsetDateTime::now_utc();
    let mid = MultiSessionId::new();
    let roles = vec![
        MemberRole {
            handle: "opus-1".into(),
            role: "Lead".into(),
        },
        MemberRole {
            handle: "neon-1".into(),
            role: "Builder".into(),
        },
    ];
    let multi = MultiSession {
        id: mid,
        workspace_id: f.ws,
        title: "Roled Team".into(),
        preview_snippet: String::new(),
        created_at: now,
        updated_at: now,
        team_id: None,
        archived: false,
        roles: roles.clone(),
        style: None,
        inline_instructions: Some("be brief".into()),
    };
    let mut m1 = session(f.ws, "opus-1", now);
    m1.multi_session_id = Some(mid);
    m1.agent_handle = Some("opus-1".into());
    let mut m2 = session(f.ws, "neon-1", now);
    m2.provider_id = ProviderId::Antigravity;
    m2.multi_session_id = Some(mid);
    m2.agent_handle = Some("neon-1".into());
    let requested = vec!["neon-1".to_string(), "sonnet-1".to_string()];
    let tm = TeamMessage {
        id: Uuid::new_v4(),
        multi_session_id: mid,
        seq: 1,
        kind: TeamMessageKind::Broadcast {
            sender_handle: "opus-1".into(),
            sender_provider: ProviderId::Claude,
            targets: vec!["opus-1".into()],
            delivery: None,
            requested: requested.clone(),
        },
        content_text: "meant for another teammate".into(),
        created_at: now,
    };
    f.writer
        .send(WriteOp::InsertMultiSessionWithHistory {
            multi,
            members: vec![(m1, Vec::new()), (m2, Vec::new())],
            team_messages: vec![tm],
        })
        .unwrap();
    f.writer.flush().unwrap();

    let loaded = block_on(f.reader.load_multi_session(mid)).unwrap();
    assert_eq!(loaded.multi.roles, roles);
    assert_eq!(
        loaded.multi.inline_instructions.as_deref(),
        Some("be brief")
    );
    assert_eq!(loaded.team_messages.len(), 1);
    assert!(matches!(
        &loaded.team_messages[0].kind,
        TeamMessageKind::Broadcast { requested: got, .. } if got == &requested
    ));

    let backup = block_on(f.reader.export_backup()).unwrap();
    assert_eq!(backup.multi_sessions[0].roles, roles);
    assert_eq!(
        backup.multi_sessions[0].inline_instructions.as_deref(),
        Some("be brief")
    );
    assert!(matches!(
        &backup.team_messages[0].kind,
        TeamMessageKind::Broadcast { requested: got, .. } if got == &requested
    ));

    let dest = Fixture::new();
    import_backup(&dest, &backup).unwrap();
    dest.writer.flush().unwrap();
    let got = block_on(dest.reader.load_multi_session(mid)).unwrap();
    assert_eq!(got.multi.roles, roles);
    assert_eq!(got.multi.inline_instructions.as_deref(), Some("be brief"));
    assert!(matches!(
        &got.team_messages[0].kind,
        TeamMessageKind::Broadcast { requested: got, .. } if got == &requested
    ));
    let raw: (Option<String>, Option<String>, Option<String>) = {
        let path = dest.path.clone();
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.query_row(
            "SELECT
                (SELECT roles FROM multi_sessions WHERE id = ?1),
                (SELECT requested FROM team_messages WHERE multi_session_id = ?1),
                (SELECT instructions FROM multi_sessions WHERE id = ?1)",
            [mid.0.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
    };
    assert!(raw.0.is_some());
    assert_eq!(raw.2.as_deref(), Some("be brief"));
    assert_eq!(raw.1, Some("neon-1,sonnet-1".into()));
}

#[test]
fn empty_roles_and_requested_are_stored_as_null() {
    use xade_core::{MultiSession, MultiSessionId, TeamMessage, TeamMessageKind};

    let f = Fixture::new();
    let now = OffsetDateTime::now_utc();
    let mid = MultiSessionId::new();
    let multi = MultiSession {
        id: mid,
        workspace_id: f.ws,
        title: "No roles".into(),
        preview_snippet: String::new(),
        created_at: now,
        updated_at: now,
        team_id: None,
        archived: false,
        roles: Vec::new(),
        style: None,

        inline_instructions: None,
    };
    let mut member = session(f.ws, "opus-1", now);
    member.multi_session_id = Some(mid);
    member.agent_handle = Some("opus-1".into());
    let tm = TeamMessage {
        id: Uuid::new_v4(),
        multi_session_id: mid,
        seq: 1,
        kind: TeamMessageKind::Broadcast {
            sender_handle: "opus-1".into(),
            sender_provider: ProviderId::Claude,
            targets: Vec::new(),
            delivery: None,
            requested: Vec::new(),
        },
        content_text: "whole team".into(),
        created_at: now,
    };
    f.writer
        .send(WriteOp::InsertMultiSessionWithHistory {
            multi,
            members: vec![(member, Vec::new())],
            team_messages: vec![tm],
        })
        .unwrap();
    f.writer.flush().unwrap();
    let conn = rusqlite::Connection::open(&f.path).unwrap();
    let (roles, requested): (Option<String>, Option<String>) = conn
        .query_row(
            "SELECT
                (SELECT roles FROM multi_sessions WHERE id = ?1),
                (SELECT requested FROM team_messages WHERE multi_session_id = ?1)",
            [mid.0.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(roles, None);
    assert_eq!(requested, None);
}

#[test]
fn session_worktree_fields_round_trip_update_and_backup() {
    let f = Fixture::new();
    let now = OffsetDateTime::now_utc();
    let mut s = session(f.ws, "Builder", now);
    let sid = s.id;
    let path = PathBuf::from("/data/worktrees/chat-1234/builder-1");
    s.worktree_path = Some(path.clone());
    s.worktree_landed_at = None;
    f.writer.send(WriteOp::InsertSession(s)).unwrap();
    f.writer.flush().unwrap();

    let (loaded, _) = block_on(f.reader.load_session(sid)).unwrap();
    assert_eq!(loaded.worktree_path, Some(path.clone()));
    assert_eq!(loaded.worktree_landed_at, None);

    let at = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_234);
    f.writer
        .send(WriteOp::SetWorktreeLandedAt {
            session_id: sid,
            at: Some(at),
        })
        .unwrap();
    f.writer.flush().unwrap();
    let (loaded, _) = block_on(f.reader.load_session(sid)).unwrap();
    assert_eq!(loaded.worktree_landed_at, Some(at));

    let backup = block_on(f.reader.export_backup()).unwrap();
    assert_eq!(backup.sessions[0].worktree_path, Some(path.clone()));
    assert_eq!(backup.sessions[0].worktree_landed_at, Some(at));

    let dest = Fixture::new();
    import_backup(&dest, &backup).unwrap();
    dest.writer.flush().unwrap();
    let (got, _) = block_on(dest.reader.load_session(sid)).unwrap();
    assert_eq!(got.worktree_path, Some(path));
    assert_eq!(got.worktree_landed_at, Some(at));

    f.writer
        .send(WriteOp::SetWorktreeLandedAt {
            session_id: sid,
            at: None,
        })
        .unwrap();
    f.writer.flush().unwrap();
    let (loaded, _) = block_on(f.reader.load_session(sid)).unwrap();
    assert_eq!(loaded.worktree_landed_at, None);
}

#[test]
fn team_style_round_trips_and_unknown_text_reads_as_none() {
    use xade_core::{MultiSession, MultiSessionId, TeamStyle};

    let f = Fixture::new();
    let now = OffsetDateTime::now_utc();
    let mid = MultiSessionId::new();
    let multi = MultiSession {
        id: mid,
        workspace_id: f.ws,
        title: "Styled Team".into(),
        preview_snippet: String::new(),
        created_at: now,
        updated_at: now,
        team_id: None,
        archived: false,
        roles: Vec::new(),
        style: Some(TeamStyle::PlanTogetherFirst),

        inline_instructions: None,
    };
    let mut member = session(f.ws, "opus-1", now);
    member.multi_session_id = Some(mid);
    member.agent_handle = Some("opus-1".into());
    f.writer
        .send(WriteOp::InsertMultiSession {
            multi,
            members: vec![member],
        })
        .unwrap();
    f.writer.flush().unwrap();

    let loaded = block_on(f.reader.load_multi_session(mid)).unwrap();
    assert_eq!(loaded.multi.style, Some(TeamStyle::PlanTogetherFirst));
    let backup = block_on(f.reader.export_backup()).unwrap();
    assert_eq!(
        backup.multi_sessions[0].style,
        Some(TeamStyle::PlanTogetherFirst)
    );

    let dest = Fixture::new();
    import_backup(&dest, &backup).unwrap();
    dest.writer.flush().unwrap();
    let got = block_on(dest.reader.load_multi_session(mid)).unwrap();
    assert_eq!(got.multi.style, Some(TeamStyle::PlanTogetherFirst));

    let conn = rusqlite::Connection::open(&dest.path).unwrap();
    conn.execute(
        "UPDATE multi_sessions SET style = 'mystery' WHERE id = ?1",
        [mid.0.to_string()],
    )
    .unwrap();
    drop(conn);
    let got = block_on(dest.reader.load_multi_session(mid)).unwrap();
    assert_eq!(got.multi.style, None);
}

#[test]
fn steered_broadcast_delivery_round_trips() {
    use xade_core::{MultiSession, MultiSessionId, TeamMessage, TeamMessageKind};

    let f = Fixture::new();
    let now = OffsetDateTime::now_utc();
    let mid = MultiSessionId::new();
    let multi = MultiSession {
        id: mid,
        workspace_id: f.ws,
        title: "Steer team".into(),
        preview_snippet: String::new(),
        created_at: now,
        updated_at: now,
        team_id: None,
        archived: false,
        roles: Vec::new(),
        style: None,

        inline_instructions: None,
    };
    let mut member = session(f.ws, "opus-1", now);
    member.multi_session_id = Some(mid);
    member.agent_handle = Some("opus-1".into());
    f.writer
        .send(WriteOp::InsertMultiSession {
            multi,
            members: vec![member],
        })
        .unwrap();
    let tm = TeamMessage {
        id: Uuid::new_v4(),
        multi_session_id: mid,
        seq: 1,
        kind: TeamMessageKind::Broadcast {
            sender_handle: "opus-1".into(),
            sender_provider: ProviderId::Claude,
            targets: vec!["flash".into()],
            delivery: Some(Delivery::Steered),
            requested: Vec::new(),
        },
        content_text: "adjust the current work".into(),
        created_at: now,
    };
    f.writer
        .send(WriteOp::InsertTeamMessage(tm.clone()))
        .unwrap();
    f.writer.flush().unwrap();
    let loaded = block_on(f.reader.load_multi_session(mid)).unwrap();
    assert_eq!(loaded.team_messages.len(), 1);
    assert_eq!(loaded.team_messages[0].id, tm.id);
    assert_eq!(loaded.team_messages[0].kind, tm.kind);
    assert_eq!(loaded.team_messages[0].content_text, tm.content_text);
}

#[test]
fn update_team_message_delivery_persists_steered_broadcast() {
    use xade_core::{MultiSession, MultiSessionId, TeamMessage, TeamMessageKind};

    let f = Fixture::new();
    let now = OffsetDateTime::now_utc();
    let mid = MultiSessionId::new();
    let multi = MultiSession {
        id: mid,
        workspace_id: f.ws,
        title: "Pending steer".into(),
        preview_snippet: String::new(),
        created_at: now,
        updated_at: now,
        team_id: None,
        archived: false,
        roles: Vec::new(),
        style: None,

        inline_instructions: None,
    };
    let mut member = session(f.ws, "opus-1", now);
    member.multi_session_id = Some(mid);
    member.agent_handle = Some("opus-1".into());
    f.writer
        .send(WriteOp::InsertMultiSession {
            multi,
            members: vec![member],
        })
        .unwrap();
    let tm = TeamMessage {
        id: Uuid::new_v4(),
        multi_session_id: mid,
        seq: 1,
        kind: TeamMessageKind::Broadcast {
            sender_handle: "opus-1".into(),
            sender_provider: ProviderId::Claude,
            targets: vec!["flash".into()],
            delivery: None,
            requested: Vec::new(),
        },
        content_text: "waiting broadcast".into(),
        created_at: now,
    };
    f.writer
        .send(WriteOp::InsertTeamMessage(tm.clone()))
        .unwrap();
    f.writer
        .send(WriteOp::UpdateTeamMessageDelivery {
            id: tm.id,
            delivery: Delivery::Steered,
        })
        .unwrap();
    f.writer.flush().unwrap();
    let loaded = block_on(f.reader.load_multi_session(mid)).unwrap();
    assert!(
        matches!(
            &loaded.team_messages[0].kind,
            TeamMessageKind::Broadcast {
                delivery: Some(Delivery::Steered),
                ..
            }
        ),
        "{:?}",
        loaded.team_messages[0].kind
    );
}

#[test]
fn insert_multi_session_with_history_stores_seeded_messages_and_preview() {
    use xade_core::{MultiSession, MultiSessionId, TeamMessage, TeamMessageKind};

    let f = Fixture::new();
    let mid = MultiSessionId::new();
    let now = OffsetDateTime::now_utc();
    let earlier = now - time::Duration::seconds(10);

    let multi = MultiSession {
        id: mid,
        workspace_id: f.ws,
        title: "Promoted Chat".into(),
        preview_snippet: String::new(),
        created_at: now,
        updated_at: now,
        team_id: None,
        archived: false,
        roles: Vec::new(),
        style: None,

        inline_instructions: None,
    };
    let mut m1 = session(f.ws, "opus-1", now);
    m1.multi_session_id = Some(mid);
    m1.agent_handle = Some("opus-1".into());
    let mut m2 = session(f.ws, "neon-1", now);
    m2.provider_id = ProviderId::Antigravity;
    m2.multi_session_id = Some(mid);
    m2.agent_handle = Some("neon-1".into());
    let m1_id = m1.id;

    let mut u1 = message(m1_id, 1, Role::User, "initial question");
    u1.created_at = earlier;
    let mut a1 = message(m1_id, 2, Role::Assistant, "initial answer");
    a1.created_at = earlier + time::Duration::seconds(1);
    a1.provider_id = Some(ProviderId::Claude);
    let tm1 = TeamMessage {
        id: Uuid::new_v4(),
        multi_session_id: mid,
        seq: 1,
        kind: TeamMessageKind::User {
            target: None,
            delivery: None,
        },
        content_text: "initial question".into(),
        created_at: earlier,
    };

    f.writer
        .send(WriteOp::InsertMultiSessionWithHistory {
            multi,
            members: vec![(m1, vec![u1, a1]), (m2, Vec::new())],
            team_messages: vec![tm1],
        })
        .unwrap();
    f.writer.flush().unwrap();

    let loaded = block_on(f.reader.load_multi_session(mid)).unwrap();
    assert_eq!(loaded.multi.preview_snippet, "initial answer");
    assert_eq!(loaded.members.len(), 2);
    assert_eq!(loaded.members[0].1.len(), 2);
    assert_eq!(loaded.members[0].1[1].provider_id, Some(ProviderId::Claude));
    assert!(loaded.members[1].1.is_empty());
    assert_eq!(loaded.team_messages.len(), 1);
    assert_eq!(block_on(f.reader.max_team_seq(mid)).unwrap(), 1);

    // Team feed message is searchable once, without duplicate member-session rows.
    let hits = f.search(Some(f.ws), "initial question").items;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].multi_id(), Some(mid));
}

// ---- backup export and import ----

fn import_backup(
    f: &Fixture,
    backup: &xade_store::StoreBackup,
) -> Result<xade_store::BackupImportCounts, String> {
    let (reply, done) = std::sync::mpsc::channel();
    f.writer
        .send(WriteOp::ImportBackup {
            backup: backup.clone(),
            reply,
        })
        .unwrap();
    done.recv().unwrap()
}

/// A source database with a standalone chat and a two-member multi-session in `/tmp/project`,
/// plus a second workspace `/tmp/other` holding one chat.
fn backup_source() -> (Fixture, xade_store::StoreBackup) {
    use xade_core::{MultiSession, MultiSessionId, TeamMessage, TeamMessageKind};

    let f = Fixture::new();
    let other = WorkspaceId::new();
    let mut other_ws = workspace(other, "/tmp/other");
    other_ws.is_open = true;
    f.writer.send(WriteOp::UpsertWorkspace(other_ws)).unwrap();

    let solo = f.add_session("Solo chat", 60);
    f.add_message(solo, 1, Role::User, "please refactor the zebra module");
    f.add_message(solo, 2, Role::Assistant, "zebra module refactored");
    f.writer
        .send(WriteOp::SaveTurnCheck(turn_check_run(
            solo,
            Uuid::new_v4(),
            "tc-solo",
            "xade check README.md",
            Some(0),
            "xade-check: ok files=1\n",
            f.base,
        )))
        .unwrap();
    let elsewhere = f.add_session_in(other, "Other chat", 30);
    f.add_message(elsewhere, 1, Role::User, "hello from the other workspace");

    let now = OffsetDateTime::now_utc();
    let mid = MultiSessionId::new();
    let multi = MultiSession {
        id: mid,
        workspace_id: f.ws,
        title: "Build the quokka feature".into(),
        preview_snippet: String::new(),
        created_at: now,
        updated_at: now,
        team_id: None,
        archived: false,
        roles: Vec::new(),
        style: None,

        inline_instructions: None,
    };
    let mut m1 = session(f.ws, "opus-1", now);
    m1.multi_session_id = Some(mid);
    m1.agent_handle = Some("opus-1".into());
    m1.provider_session_id = Some("psid-m1".into());
    let mut m2 = session(f.ws, "neon-1", now);
    m2.provider_id = ProviderId::Antigravity;
    m2.multi_session_id = Some(mid);
    m2.agent_handle = Some("neon-1".into());
    let m1_id = m1.id;
    let tm = TeamMessage {
        id: Uuid::new_v4(),
        multi_session_id: mid,
        seq: 1,
        kind: TeamMessageKind::User {
            target: None,
            delivery: None,
        },
        content_text: "kickoff the quokka work".into(),
        created_at: now,
    };
    let directed = TeamMessage {
        id: Uuid::new_v4(),
        multi_session_id: mid,
        seq: 2,
        kind: TeamMessageKind::Broadcast {
            sender_handle: "opus-1".into(),
            sender_provider: ProviderId::Claude,
            targets: vec!["neon-1".into()],
            delivery: None,
            requested: Vec::new(),
        },
        content_text: "directed quokka note".into(),
        created_at: now,
    };
    f.writer
        .send(WriteOp::InsertMultiSessionWithHistory {
            multi,
            members: vec![
                (m1, vec![message(m1_id, 1, Role::User, "member prompt")]),
                (m2, Vec::new()),
            ],
            team_messages: vec![tm, directed],
        })
        .unwrap();
    f.writer.flush().unwrap();
    let backup = block_on(f.reader.export_backup()).unwrap();
    (f, backup)
}

#[test]
fn export_backup_holds_every_table() {
    let (_f, backup) = backup_source();
    assert_eq!(backup.workspaces.len(), 2);
    // Two standalone sessions, then the two members in roster order.
    assert_eq!(backup.sessions.len(), 4);
    assert!(backup.sessions[..2]
        .iter()
        .all(|s| s.multi_session_id.is_none()));
    let handles: Vec<_> = backup.sessions[2..]
        .iter()
        .map(|s| s.agent_handle.as_deref().unwrap())
        .collect();
    assert_eq!(handles, ["opus-1", "neon-1"]);
    assert_eq!(backup.messages.len(), 4);
    assert_eq!(backup.multi_sessions.len(), 1);
    assert_eq!(backup.team_messages.len(), 2);
    assert_eq!(backup.turn_checks.len(), 1);
    assert_eq!(backup.turn_checks[0].command, "xade check README.md");

    let mut old = serde_json::to_value(&backup).unwrap();
    old.as_object_mut().unwrap().remove("turn_checks");
    let old: xade_store::StoreBackup = serde_json::from_value(old).unwrap();
    assert!(old.turn_checks.is_empty());
}

#[test]
fn import_backup_restores_history_with_search_into_an_empty_store() {
    let (_src, backup) = backup_source();
    let dest = Fixture::new();
    let counts = import_backup(&dest, &backup).unwrap();

    // `/tmp/project` exists in `dest` under another id; only `/tmp/other` is new.
    assert_eq!(counts.workspaces_added, 1);
    assert_eq!((counts.sessions_added, counts.sessions_skipped), (2, 0));
    assert_eq!(
        (counts.multi_sessions_added, counts.multi_sessions_skipped),
        (1, 0)
    );

    dest.writer.flush().unwrap();
    let got = block_on(dest.reader.export_backup()).unwrap();
    assert_eq!(got.sessions.len(), 4);
    assert_eq!(got.messages.len(), 4);
    assert_eq!(got.team_messages.len(), 2);
    assert_eq!(got.turn_checks.len(), 1);
    assert_eq!(got.turn_checks[0].id, "tc-solo");
    assert!(got.team_messages.iter().any(|m| matches!(
        &m.kind,
        xade_core::TeamMessageKind::Broadcast { targets, .. } if targets == &["neon-1".to_string()]
    )));
    let handles: Vec<_> = got.sessions[2..]
        .iter()
        .map(|s| s.agent_handle.as_deref().unwrap())
        .collect();
    assert_eq!(handles, ["opus-1", "neon-1"]);

    // Message text, a session title and a Team feed entry are all searchable once more.
    assert_eq!(dest.titles("zebra"), ["Solo chat"]);
    assert_eq!(dest.titles("Other chat"), ["Other chat"]);
    assert_eq!(dest.titles("quokka"), ["Build the quokka feature"]);
    // The member prompt stays out of search, like any member message.
    assert!(dest.titles("member prompt").is_empty());
}

#[test]
fn import_backup_maps_workspaces_by_path_and_keeps_open_state() {
    let (_src, backup) = backup_source();
    let dest = Fixture::new();
    import_backup(&dest, &backup).unwrap();
    dest.writer.flush().unwrap();

    let workspaces = block_on(dest.reader.list_workspaces()).unwrap();
    assert_eq!(workspaces.len(), 2, "no second row for a known path");
    let known = workspaces
        .iter()
        .find(|w| w.root_path.as_path() == std::path::Path::new("/tmp/project"))
        .unwrap();
    assert_eq!(known.id, dest.ws);
    let added = workspaces
        .iter()
        .find(|w| w.root_path.as_path() == std::path::Path::new("/tmp/other"))
        .unwrap();
    assert!(added.is_open);
    assert!(workspaces.iter().all(|w| {
        let sessions = block_on(dest.reader.list_sessions(Some(w.id), None, 0, 50)).unwrap();
        sessions.items.iter().all(|c| c.workspace_id == w.id)
    }));
    let scoped = block_on(dest.reader.list_sessions(Some(dest.ws), None, 0, 50)).unwrap();
    assert_eq!(
        scoped.total, 2,
        "the chat and the multi-session of /tmp/project"
    );
}

#[test]
fn import_backup_gives_a_colliding_workspace_id_a_fresh_one() {
    let (_src, mut backup) = backup_source();
    let dest = Fixture::new();
    // The backup's `/tmp/other` carries the id `dest` already uses for `/tmp/project`.
    let other = backup
        .workspaces
        .iter()
        .position(|w| w.root_path.as_path() == std::path::Path::new("/tmp/other"))
        .unwrap();
    let old = backup.workspaces[other].id;
    backup.workspaces[other].id = dest.ws;
    for s in backup.sessions.iter_mut().filter(|s| s.workspace_id == old) {
        s.workspace_id = dest.ws;
    }
    import_backup(&dest, &backup).unwrap();
    dest.writer.flush().unwrap();

    let workspaces = block_on(dest.reader.list_workspaces()).unwrap();
    assert_eq!(workspaces.len(), 2);
    let added = workspaces
        .iter()
        .find(|w| w.root_path.as_path() == std::path::Path::new("/tmp/other"))
        .unwrap();
    assert_ne!(added.id, dest.ws);
    let in_added = block_on(dest.reader.list_sessions(Some(added.id), None, 0, 50)).unwrap();
    assert_eq!(in_added.total, 1);
}

#[test]
fn import_backup_twice_adds_nothing() {
    let (_src, backup) = backup_source();
    let dest = Fixture::new();
    import_backup(&dest, &backup).unwrap();
    dest.writer.flush().unwrap();
    let first = block_on(dest.reader.export_backup()).unwrap();

    let again = import_backup(&dest, &backup).unwrap();
    assert_eq!(
        (
            again.workspaces_added,
            again.sessions_added,
            again.multi_sessions_added
        ),
        (0, 0, 0)
    );
    assert_eq!(
        (again.sessions_skipped, again.multi_sessions_skipped),
        (2, 1)
    );
    dest.writer.flush().unwrap();
    assert_eq!(block_on(dest.reader.export_backup()).unwrap(), first);
    assert_eq!(
        dest.titles("zebra"),
        ["Solo chat"],
        "no duplicate search rows"
    );
}

#[test]
fn import_backup_skips_a_session_the_provider_already_has() {
    let (_src, mut backup) = backup_source();
    let dest = Fixture::new();
    let mut known = session(dest.ws, "Imported from the CLI", OffsetDateTime::now_utc());
    known.origin = SessionOrigin::ClaudeCode;
    known.provider_session_id = Some("same-provider-id".into());
    dest.writer.send(WriteOp::InsertSession(known)).unwrap();

    let solo = backup
        .sessions
        .iter_mut()
        .find(|s| s.title == "Solo chat")
        .unwrap();
    solo.provider_session_id = Some("same-provider-id".into());
    let solo_id = solo.id;

    let counts = import_backup(&dest, &backup).unwrap();
    assert_eq!((counts.sessions_added, counts.sessions_skipped), (1, 1));
    dest.writer.flush().unwrap();
    let got = block_on(dest.reader.export_backup()).unwrap();
    assert!(got.messages.iter().all(|m| m.session_id != solo_id));
}

#[test]
fn import_backup_skips_members_of_a_known_multi_session_and_dangling_messages() {
    let (_src, mut backup) = backup_source();
    let dest = Fixture::new();
    import_backup(&dest, &backup).unwrap();

    // The same multi-session under a changed member id: skipped with its members, not doubled.
    for s in backup
        .sessions
        .iter_mut()
        .filter(|s| s.multi_session_id.is_some())
    {
        s.id = SessionId::new();
        s.provider_session_id = None;
    }
    // A message of a session the backup does not hold is dropped, not an error.
    backup
        .messages
        .push(message(SessionId::new(), 1, Role::User, "orphan text"));
    let counts = import_backup(&dest, &backup).unwrap();
    assert_eq!(counts.multi_sessions_skipped, 1);
    dest.writer.flush().unwrap();
    let got = block_on(dest.reader.export_backup()).unwrap();
    assert_eq!(got.sessions.len(), 4);
    assert_eq!(got.messages.len(), 4);
}

#[test]
fn a_failed_import_backup_changes_nothing() {
    let (_src, mut backup) = backup_source();
    let dest = Fixture::new();
    // Two messages with one id in different sessions are fine (`OR IGNORE`), but a team message
    // repeating a `(multi_session_id, seq)` breaks the UNIQUE constraint half way through.
    let dup = backup.team_messages[0].clone();
    backup.team_messages.push(xade_core::TeamMessage {
        id: Uuid::new_v4(),
        ..dup
    });
    assert!(import_backup(&dest, &backup).is_err());
    dest.writer.flush().unwrap();
    let got = block_on(dest.reader.export_backup()).unwrap();
    assert_eq!(got.sessions.len(), 0);
    assert_eq!(got.multi_sessions.len(), 0);
    assert_eq!(got.workspaces.len(), 1, "only the fixture's own workspace");
}

#[test]
fn truncating_messages_erases_them_search_rows_and_the_provider_session() {
    let f = Fixture::new();
    let sid = f.add_session("Rewind me", 10);
    f.add_message(sid, 1, Role::User, "first quokka prompt");
    f.add_message(sid, 2, Role::Assistant, "first quokka answer");
    f.add_message(sid, 3, Role::User, "second zebra prompt");
    f.add_message(sid, 4, Role::Assistant, "second zebra answer");
    f.writer
        .send(WriteOp::MarkSent {
            id: sid,
            model_id: "claude-opus-4-6".into(),
            effort: Effort::High,
        })
        .unwrap();
    f.writer
        .send(WriteOp::UpdateSession {
            id: sid,
            title: None,
            provider_session_id: Some("psid-1".into()),
            model_id: None,
            effort: None,
            auto_mode: None,
            checks_enabled: None,
            checks_announced: None,
            instructed_session: None,
            preview_snippet: None,
            usage: None,
        })
        .unwrap();
    f.writer.flush().unwrap();
    assert_eq!(f.titles("zebra"), ["Rewind me"]);
    let (before, _) = block_on(f.reader.load_session(sid)).unwrap();
    assert_eq!(before.provider_session_id.as_deref(), Some("psid-1"));

    f.writer
        .send(WriteOp::TruncateSessionMessages {
            session_id: sid,
            from_seq: 3,
        })
        .unwrap();
    f.writer.flush().unwrap();
    let (session, messages) = block_on(f.reader.load_session(sid)).unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(session.provider_session_id, None);
    assert_eq!(session.preview_snippet, "first quokka answer");
    assert_eq!(session.sent_model_id, "claude-opus-4-6");
    assert!(f.titles("zebra").is_empty());
    assert_eq!(f.titles("quokka"), ["Rewind me"]);

    // Nothing left: the title stays, the model and effort sent are forgotten.
    f.writer
        .send(WriteOp::TruncateSessionMessages {
            session_id: sid,
            from_seq: 1,
        })
        .unwrap();
    f.writer.flush().unwrap();
    let (session, messages) = block_on(f.reader.load_session(sid)).unwrap();
    assert!(messages.is_empty());
    assert_eq!(session.title, "Rewind me");
    assert_eq!(session.preview_snippet, "");
    assert_eq!(session.sent_model_id, "");
    assert_eq!(session.sent_effort, Effort::Default);
    assert!(f.titles("quokka").is_empty());
}

#[test]
fn db_stats_on_a_fresh_database_lists_tables_without_fts_shadows() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("fresh.db");
    let writer = StoreWriter::spawn(&path).unwrap();
    writer.flush().unwrap();
    let reader = StoreReader::open(&path).unwrap();
    let stats = block_on(reader.db_stats()).unwrap();

    assert_eq!(stats.path, path);
    assert_eq!(stats.schema_version, SCHEMA_VERSION);
    assert_eq!(stats.journal_mode, "wal");
    assert!(stats.db_bytes > 0);
    assert!(stats.page_size > 0 && stats.page_count > 0);
    assert!(!stats.sqlite_version.is_empty());
    assert!(stats.trigger_count > 0);
    assert!(stats.busy_timeout_ms > 0);
    assert!(stats.cache_size_bytes > 0);
    assert!(stats.tables.iter().all(|t| t.row_count == 0));
    let names: Vec<&str> = stats.tables.iter().map(|t| t.name.as_str()).collect();
    for expected in ["workspaces", "sessions", "messages", "search_index"] {
        assert!(names.contains(&expected), "{expected} missing in {names:?}");
    }
    assert!(names.iter().all(|n| !n.starts_with("search_index_")));
    let fts = stats
        .tables
        .iter()
        .find(|t| t.name == "search_index")
        .unwrap();
    assert!(fts.is_virtual);
    let sessions = stats.tables.iter().find(|t| t.name == "sessions").unwrap();
    assert!(!sessions.is_virtual);
    assert!(sessions.columns.iter().any(|c| c.name == "id" && c.pk));
    assert!(sessions.index_count > 0);
    // Empty tables tie on rows, so they sort by name.
    let mut sorted = names.clone();
    sorted.sort_unstable();
    assert_eq!(names, sorted);
}

#[test]
fn db_stats_counts_rows_and_foreign_keys_after_writes() {
    let f = Fixture::new();
    let s = f.add_session("one", 0);
    f.add_message(s, 1, Role::User, "hello world");
    f.add_message(s, 2, Role::Assistant, "hi there");
    f.writer.flush().unwrap();
    let stats = block_on(f.reader.db_stats()).unwrap();

    let rows = |name: &str| {
        stats
            .tables
            .iter()
            .find(|t| t.name == name)
            .unwrap()
            .row_count
    };
    assert_eq!(rows("workspaces"), 1);
    assert_eq!(rows("sessions"), 1);
    assert_eq!(rows("messages"), 2);
    assert!(rows("search_index") >= 2);
    assert!(stats.wal_bytes > 0 || stats.db_bytes > 0);
    let sizes: Vec<u64> = stats.tables.iter().map(|t| t.row_count).collect();
    assert!(sizes.windows(2).all(|w| w[0] >= w[1]));
    assert!(stats.foreign_keys.iter().any(|e| {
        e.from_table == "messages" && e.from_column == "session_id" && e.to_table == "sessions"
    }));
    assert!(stats.foreign_keys.iter().any(|e| {
        e.from_table == "sessions" && e.from_column == "workspace_id" && e.to_table == "workspaces"
    }));
    assert!(stats
        .tables
        .iter()
        .all(|t| !t.name.starts_with("search_index_")));
}

// ---- scheduled runs ----

fn stored_status(f: &Fixture, id: SessionId) -> Option<ScheduleStatus> {
    f.writer.flush().unwrap();
    block_on(f.reader.load_session(id))
        .unwrap()
        .0
        .schedule_status
}

#[test]
fn a_database_from_before_scheduled_runs_gains_the_column() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("workspace.db");
    let (ws, id) = (WorkspaceId::new(), SessionId::new());
    {
        let writer = StoreWriter::spawn(&path).unwrap();
        writer
            .send(WriteOp::UpsertWorkspace(workspace(ws, "/tmp/project")))
            .unwrap();
        let mut s = session(ws, "Old", OffsetDateTime::now_utc());
        s.id = id;
        writer.send(WriteOp::InsertSession(s)).unwrap();
        writer.flush().unwrap();
    }
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "ALTER TABLE sessions DROP COLUMN schedule_status;
         ALTER TABLE sessions DROP COLUMN reported_cost_usd;
         ALTER TABLE sessions DROP COLUMN archived;
         ALTER TABLE sessions DROP COLUMN checks_announced;
         ALTER TABLE sessions DROP COLUMN instructed_session;
         ALTER TABLE sessions DROP COLUMN worktree_path;
         ALTER TABLE sessions DROP COLUMN worktree_landed_at;
         ALTER TABLE sessions DROP COLUMN checks_enabled;
         ALTER TABLE messages DROP COLUMN starts_turn;
         ALTER TABLE multi_sessions DROP COLUMN archived;
         DROP TABLE turn_usage;
         DROP TABLE check_runs;
         DROP TABLE turn_checks; DROP TABLE solo_picks;
         DROP TABLE parked_conversations;
         ALTER TABLE sessions DROP COLUMN handoff_after_seq;
         ALTER TABLE multi_sessions DROP COLUMN roles;
         ALTER TABLE multi_sessions DROP COLUMN style;
         ALTER TABLE multi_sessions DROP COLUMN instructions;
         ALTER TABLE team_messages DROP COLUMN requested;
         PRAGMA user_version = 9;",
    )
    .unwrap();
    drop(conn);

    let writer = StoreWriter::spawn(&path).unwrap();
    let reader = StoreReader::open(&path).unwrap();
    assert_eq!(user_version(&path), SCHEMA_VERSION);
    let old = block_on(reader.load_session(id)).unwrap().0;
    assert_eq!(old.schedule_status, None);
    assert_eq!(old.instructed_session, None);
    writer
        .send(WriteOp::SetSessionScheduleStatus {
            session_id: id,
            status: ScheduleStatus::Success,
        })
        .unwrap();
    writer.flush().unwrap();
    assert_eq!(
        block_on(reader.load_session(id)).unwrap().0.schedule_status,
        Some(ScheduleStatus::Success)
    );
}

#[test]
fn starts_turn_survives_insert_fork_and_backup_restore() {
    let f = Fixture::new();
    let id = f.add_session("Autonomous", 1);
    let mut m = message(id, 1, Role::Assistant, "follow-up");
    m.starts_turn = true;
    f.writer.send(WriteOp::InsertMessage(m)).unwrap();

    let forked = session(f.ws, "Fork", f.base);
    let fork_id = forked.id;
    let mut forked_msg = message(fork_id, 1, Role::ToolCall, "");
    forked_msg.starts_turn = true;
    f.writer
        .send(WriteOp::InsertSessionWithMessages {
            session: forked,
            messages: vec![forked_msg],
        })
        .unwrap();
    f.writer.flush().unwrap();
    let (_, got) = block_on(f.reader.load_session(id)).unwrap();
    assert!(got[0].starts_turn, "inserted message keeps starts_turn");
    let (_, fork_got) = block_on(f.reader.load_session(fork_id)).unwrap();
    assert!(fork_got[0].starts_turn, "fork keeps starts_turn");

    let backup = block_on(f.reader.export_backup()).unwrap();
    let dest = Fixture::new();
    import_backup(&dest, &backup).unwrap();
    dest.writer.flush().unwrap();
    let (_, restored) = block_on(dest.reader.load_session(id)).unwrap();
    assert!(restored[0].starts_turn, "restore keeps starts_turn");
    let (_, restored_fork) = block_on(dest.reader.load_session(fork_id)).unwrap();
    assert!(
        restored_fork[0].starts_turn,
        "restored fork keeps starts_turn"
    );
}

#[test]
fn a_session_keeps_its_schedule_status_through_insert_and_fork() {
    let f = Fixture::new();
    let mut s = session(f.ws, "Nightly", f.base);
    s.schedule_status = Some(ScheduleStatus::Running);
    let id = s.id;
    f.writer.send(WriteOp::InsertSession(s)).unwrap();
    assert_eq!(stored_status(&f, id), Some(ScheduleStatus::Running));

    let mut forked = session(f.ws, "Fork", f.base);
    forked.schedule_status = Some(ScheduleStatus::Blocked);
    let fork_id = forked.id;
    f.writer
        .send(WriteOp::InsertSessionWithMessages {
            session: forked,
            messages: vec![message(fork_id, 1, Role::User, "hi")],
        })
        .unwrap();
    assert_eq!(stored_status(&f, fork_id), Some(ScheduleStatus::Blocked));

    let plain = f.add_session("Plain", 5);
    assert_eq!(stored_status(&f, plain), None);
}

#[test]
fn only_session_statuses_are_written_and_stale_runs_fail() {
    let f = Fixture::new();
    let (running, done, plain) = (
        f.add_session("Running", 3),
        f.add_session("Done", 2),
        f.add_session("Plain", 1),
    );
    for (session_id, status) in [
        (running, ScheduleStatus::Running),
        (done, ScheduleStatus::Running),
    ] {
        f.writer
            .send(WriteOp::SetSessionScheduleStatus { session_id, status })
            .unwrap();
    }
    f.writer
        .send(WriteOp::SetSessionScheduleStatus {
            session_id: done,
            status: ScheduleStatus::Success,
        })
        .unwrap();
    // Missed and Skipped have no session: nothing is written.
    for status in [ScheduleStatus::Missed, ScheduleStatus::Skipped] {
        f.writer
            .send(WriteOp::SetSessionScheduleStatus {
                session_id: plain,
                status,
            })
            .unwrap();
    }
    assert_eq!(stored_status(&f, running), Some(ScheduleStatus::Running));
    assert_eq!(stored_status(&f, done), Some(ScheduleStatus::Success));
    assert_eq!(stored_status(&f, plain), None);

    f.writer.send(WriteOp::FailStaleScheduledSessions).unwrap();
    assert_eq!(stored_status(&f, running), Some(ScheduleStatus::Failed));
    assert_eq!(stored_status(&f, done), Some(ScheduleStatus::Success));
    assert_eq!(stored_status(&f, plain), None);
}

#[test]
fn a_backup_keeps_schedule_status_and_an_older_one_imports_without_it() {
    let (src, _) = backup_source();
    let scheduled = src.add_session("Scheduled", 10);
    src.writer
        .send(WriteOp::SetSessionScheduleStatus {
            session_id: scheduled,
            status: ScheduleStatus::Success,
        })
        .unwrap();
    src.writer.flush().unwrap();
    let exported = block_on(src.reader.export_backup()).unwrap();
    let status_of = |b: &xade_store::StoreBackup| {
        b.sessions
            .iter()
            .find(|s| s.id == scheduled)
            .unwrap()
            .schedule_status
    };
    assert_eq!(status_of(&exported), Some(ScheduleStatus::Success));

    let dest = Fixture::new();
    import_backup(&dest, &exported).unwrap();
    dest.writer.flush().unwrap();
    assert_eq!(
        block_on(dest.reader.export_backup())
            .unwrap()
            .sessions
            .len(),
        exported.sessions.len()
    );
    assert_eq!(
        stored_status(&dest, scheduled),
        Some(ScheduleStatus::Success)
    );

    // A V9-shaped file has no `schedule_status` on its sessions.
    let mut json = serde_json::to_value(&exported).unwrap();
    for s in json["sessions"].as_array_mut().unwrap() {
        s.as_object_mut()
            .unwrap()
            .remove("schedule_status")
            .unwrap();
    }
    let backup: xade_store::StoreBackup = serde_json::from_value(json).unwrap();
    assert_eq!(status_of(&backup), None);
    let old = Fixture::new();
    import_backup(&old, &backup).unwrap();
    assert_eq!(stored_status(&old, scheduled), None);
}

#[test]
fn archived_sessions_and_multi_sessions_hide_from_listings_but_stay_searchable() {
    use xade_core::{MultiSession, MultiSessionId};

    let f = Fixture::new();
    let solo = f.add_session("Archivable shelf", 20);
    f.add_message(solo, 1, Role::User, "archived prompt text");
    f.writer.flush().unwrap();
    let session_before = block_on(f.reader.load_session(solo)).unwrap().0;

    let mid = MultiSessionId::new();
    let mut member = session(f.ws, "opus-1", f.base);
    member.multi_session_id = Some(mid);
    member.agent_handle = Some("opus-1".into());
    let multi = MultiSession {
        id: mid,
        workspace_id: f.ws,
        title: "Team shelf".into(),
        preview_snippet: String::new(),
        created_at: f.base,
        updated_at: f.base,
        team_id: None,
        archived: false,
        roles: Vec::new(),
        style: None,

        inline_instructions: None,
    };
    f.writer
        .send(WriteOp::InsertMultiSession {
            multi,
            members: vec![member],
        })
        .unwrap();
    f.writer.flush().unwrap();
    let multi_before = block_on(f.reader.load_multi_session(mid)).unwrap().multi;
    let listed = block_on(f.reader.list_sessions(None, None, 0, 24)).unwrap();
    assert_eq!(listed.total, 2);
    assert!(listed.items.iter().all(|c| !c.archived));

    f.writer
        .send(WriteOp::SetSessionArchived {
            id: solo,
            archived: true,
        })
        .unwrap();
    f.writer
        .send(WriteOp::SetMultiSessionArchived {
            id: mid,
            archived: true,
        })
        .unwrap();
    f.writer.flush().unwrap();

    let listed = block_on(f.reader.list_sessions(None, None, 0, 24)).unwrap();
    assert_eq!(listed.total, 0);
    assert!(listed.items.is_empty());

    let session_after = block_on(f.reader.load_session(solo)).unwrap().0;
    assert!(session_after.archived);
    assert_eq!(session_after.updated_at, session_before.updated_at);
    let multi_after = block_on(f.reader.load_multi_session(mid)).unwrap().multi;
    assert!(multi_after.archived);
    assert_eq!(multi_after.updated_at, multi_before.updated_at);

    for q in ["Archivable", "Ar"] {
        let hits = f.search(None, q);
        let card = hits
            .items
            .iter()
            .find(|c| c.session_id() == Some(solo))
            .unwrap();
        assert!(card.archived, "query {q}");
    }
    for q in ["Team", "Te"] {
        let hits = f.search(None, q);
        let card = hits
            .items
            .iter()
            .find(|c| c.multi_id() == Some(mid))
            .unwrap();
        assert!(card.archived, "query {q}");
    }
    assert!(f.search(None, "").items.is_empty());

    f.writer
        .send(WriteOp::SetSessionArchived {
            id: solo,
            archived: false,
        })
        .unwrap();
    f.writer
        .send(WriteOp::SetMultiSessionArchived {
            id: mid,
            archived: false,
        })
        .unwrap();
    f.writer.flush().unwrap();
    let listed = block_on(f.reader.list_sessions(None, None, 0, 24)).unwrap();
    assert_eq!(listed.total, 2);
    assert!(listed.items.iter().all(|c| !c.archived));
    assert_eq!(
        block_on(f.reader.load_session(solo)).unwrap().0.updated_at,
        session_before.updated_at
    );
    assert_eq!(
        block_on(f.reader.load_multi_session(mid))
            .unwrap()
            .multi
            .updated_at,
        multi_before.updated_at
    );
}

#[test]
fn a_backup_preserves_archived_sessions_and_multi_sessions() {
    let (src, initial) = backup_source();
    let mid = initial.multi_sessions[0].id;
    let solo = src.add_session("Archived chat", 10);
    src.writer
        .send(WriteOp::SetSessionArchived {
            id: solo,
            archived: true,
        })
        .unwrap();
    src.writer
        .send(WriteOp::SetMultiSessionArchived {
            id: mid,
            archived: true,
        })
        .unwrap();
    src.writer.flush().unwrap();
    let exported = block_on(src.reader.export_backup()).unwrap();
    assert!(
        exported
            .sessions
            .iter()
            .find(|s| s.id == solo)
            .unwrap()
            .archived
    );
    assert!(
        exported
            .multi_sessions
            .iter()
            .find(|m| m.id == mid)
            .unwrap()
            .archived
    );

    let dest = Fixture::new();
    import_backup(&dest, &exported).unwrap();
    dest.writer.flush().unwrap();
    let restored = block_on(dest.reader.export_backup()).unwrap();
    assert!(
        restored
            .sessions
            .iter()
            .find(|s| s.id == solo)
            .unwrap()
            .archived
    );
    assert!(
        restored
            .multi_sessions
            .iter()
            .find(|m| m.id == mid)
            .unwrap()
            .archived
    );
    let listed = block_on(dest.reader.list_sessions(None, None, 0, 50)).unwrap();
    assert!(listed
        .items
        .iter()
        .all(|c| c.session_id() != Some(solo) && c.multi_id() != Some(mid)));
    assert!(dest
        .search(None, "Archived chat")
        .items
        .iter()
        .any(|c| c.session_id() == Some(solo) && c.archived));
    assert!(dest
        .search(None, "quokka")
        .items
        .iter()
        .any(|c| c.multi_id() == Some(mid) && c.archived));

    // An older backup JSON without `archived` deserializes and imports as unarchived.
    let mut json = serde_json::to_value(&exported).unwrap();
    for s in json["sessions"].as_array_mut().unwrap() {
        s.as_object_mut().unwrap().remove("archived").unwrap();
    }
    for m in json["multi_sessions"].as_array_mut().unwrap() {
        m.as_object_mut().unwrap().remove("archived").unwrap();
    }
    let legacy: xade_store::StoreBackup = serde_json::from_value(json).unwrap();
    assert!(legacy.sessions.iter().all(|s| !s.archived));
    assert!(legacy.multi_sessions.iter().all(|m| !m.archived));
    let old = Fixture::new();
    import_backup(&old, &legacy).unwrap();
    old.writer.flush().unwrap();
    let old_got = block_on(old.reader.export_backup()).unwrap();
    assert!(
        !old_got
            .sessions
            .iter()
            .find(|s| s.id == solo)
            .unwrap()
            .archived
    );
    assert!(
        !old_got
            .multi_sessions
            .iter()
            .find(|m| m.id == mid)
            .unwrap()
            .archived
    );
}

#[test]
fn usage_counts_what_the_cost_grew_by_and_outlives_the_session() {
    let f = Fixture::new();
    let id = f.add_session("one", 0);
    f.add_message(id, 1, Role::User, "hello");
    let turn = |cost_usd| {
        f.writer
            .send(WriteOp::ApplyTurnUsage {
                session_id: id,
                turn: UsageTotals {
                    input_tokens: 10,
                    output_tokens: 5,
                    cost_usd,
                    ..Default::default()
                },
            })
            .unwrap();
    };
    let provider_session = |name: &str| {
        f.writer
            .send(WriteOp::UpdateSession {
                id,
                title: None,
                provider_session_id: Some(name.into()),
                model_id: None,
                effort: None,
                auto_mode: None,
                checks_enabled: None,
                checks_announced: None,
                instructed_session: None,
                preview_snippet: None,
                usage: None,
            })
            .unwrap();
    };
    provider_session("first");
    turn(1.0);
    // The same conversation, resumed: the total goes on.
    provider_session("first");
    turn(1.5);
    // Nothing reported, then a new conversation counting from zero.
    turn(0.0);
    provider_session("second");
    turn(2.0);
    f.writer.flush().unwrap();

    let report = block_on(f.reader.usage(30)).unwrap();
    assert_eq!(report.turns.iter().map(|r| r.turns).sum::<u64>(), 4);
    assert_eq!(report.turns.iter().map(|r| r.costed_turns).sum::<u64>(), 3);
    assert_eq!(report.turns.iter().map(|r| r.cost_usd).sum::<f64>(), 3.5);
    assert_eq!(report.turns.iter().map(|r| r.input_tokens).sum::<u64>(), 40);
    assert!(report.turns.iter().all(|r| !r.estimated));
    assert_eq!(report.workspaces.len(), 1);

    f.writer.send(WriteOp::DeleteSession(id)).unwrap();
    f.writer.flush().unwrap();
    let after = block_on(f.reader.usage(30)).unwrap();
    assert_eq!(after.turns, report.turns);
}

#[test]
fn an_imported_session_counts_neither_tokens_nor_prompts() {
    let f = Fixture::new();
    let (id, op) = import_op(&f, "other", "t", &["x"], 5);
    f.writer.send(op).unwrap();
    f.add_message(id, 2, Role::User, "continued here");
    f.writer
        .send(WriteOp::ApplyTurnUsage {
            session_id: id,
            turn: UsageTotals {
                input_tokens: 10,
                ..Default::default()
            },
        })
        .unwrap();
    f.writer.flush().unwrap();
    let report = block_on(f.reader.usage(730)).unwrap();
    assert!(report.turns.is_empty() && report.activity.is_empty());
    let (s, _) = block_on(f.reader.load_session(id)).unwrap();
    assert_eq!(s.usage.input_tokens, 17, "its own totals still grow");
}

#[test]
fn a_tree_print_keeps_other_payload_keys_and_reloads_as_a_fresh_pass() {
    use xade_proof::{CheckRow, CheckStatus, LastEdit, TreePrint};
    let f = Fixture::new();
    let sid = f.add_session("checks", 0);
    let mut m = message(sid, 1, Role::ToolResult, "ok");
    m.tool_use_id = Some("call-1".into());
    m.tool_payload_json = Some(r#"{"backgroundTaskId":"keep","content":[]}"#.into());
    f.writer.send(WriteOp::InsertMessage(m)).unwrap();
    let print = TreePrint {
        files: [1; 16],
        locks: [2; 16],
    };
    f.writer
        .send(WriteOp::SetTreePrint {
            session_id: sid,
            tool_use_id: "call-1".into(),
            print: print.to_text(),
        })
        .unwrap();
    f.writer.flush().unwrap();
    let (_, messages) = block_on(f.reader.load_session(sid)).unwrap();
    let payload: serde_json::Value =
        serde_json::from_str(messages[0].tool_payload_json.as_deref().unwrap()).unwrap();
    assert_eq!(payload[TREE_PRINT_KEY], print.to_text());
    assert_eq!(payload["backgroundTaskId"], "keep");
    assert_eq!(payload["content"], serde_json::json!([]));

    let stored =
        TreePrint::parse(&xade_core::tree_print(messages[0].tool_payload_json.as_deref()).unwrap())
            .unwrap();
    let row = CheckRow {
        status: CheckStatus::Passed,
        name: "tests".into(),
        description: String::new(),
        detail: "cargo test".into(),
        detail_is_command: true,
        started_at: Some(f.base),
        ended_at: Some(f.base),
        no_tests: false,
        was_failing: false,
        output_call: Some("call-1".into()),
        tree: Some(stored),
        dir: None,
        foreign: false,
        foreign_edited_after: false,
        wrong_checkout: None,
        branch: None,
    };
    let restart = f.base + Duration::seconds(1);
    let edit = |tree| {
        Some(LastEdit {
            files: None,
            locks: None,
            tree: Some((tree, f.base)),
        })
    };
    assert_eq!(
        row.shown_status(edit(print), restart),
        CheckStatus::Passed,
        "equal prints cancel the restart rule"
    );
    let other = TreePrint {
        files: [3; 16],
        locks: [4; 16],
    };
    assert_eq!(
        row.shown_status(edit(other), restart),
        CheckStatus::OutOfDate,
        "a different tree print is out of date"
    );
}

#[test]
fn a_background_end_skips_a_malformed_payload() {
    let f = Fixture::new();
    let sid = f.add_session("background", 0);
    let mut m = message(sid, 1, Role::ToolResult, "");
    m.tool_use_id = Some("call-1".into());
    m.tool_payload_json = Some("not json".into());
    f.writer.send(WriteOp::InsertMessage(m)).unwrap();
    f.writer
        .send(WriteOp::SetBackgroundEnd {
            session_id: sid,
            tool_use_id: "call-1".into(),
            end: TaskEnd::Failed,
        })
        .unwrap();
    // Shares the write batch with the skipped update.
    f.writer
        .send(WriteOp::InsertMessage(message(
            sid,
            2,
            Role::Assistant,
            "kept",
        )))
        .unwrap();
    f.writer.flush().unwrap();
    let (_, messages) = block_on(f.reader.load_session(sid)).unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].tool_payload_json.as_deref(), Some("not json"));
}

#[test]
fn a_background_end_is_stored_on_its_tool_result() {
    let f = Fixture::new();
    let sid = f.add_session("background", 0);
    for (seq, role) in [(1, Role::ToolCall), (2, Role::ToolResult)] {
        let mut m = message(sid, seq, role, "");
        m.tool_use_id = Some("call-1".into());
        m.tool_payload_json = Some(r#"{"backgroundTaskId":"b1"}"#.into());
        f.writer.send(WriteOp::InsertMessage(m)).unwrap();
    }
    f.writer
        .send(WriteOp::SetBackgroundEnd {
            session_id: sid,
            tool_use_id: "call-1".into(),
            end: TaskEnd::Failed,
        })
        .unwrap();
    f.writer.flush().unwrap();
    let (_, messages) = block_on(f.reader.load_session(sid)).unwrap();
    let payload = |i: usize| -> serde_json::Value {
        serde_json::from_str(messages[i].tool_payload_json.as_deref().unwrap()).unwrap()
    };
    assert_eq!(payload(1)[BACKGROUND_END_KEY], "failed");
    assert_eq!(payload(1)["backgroundTaskId"], "b1");
    assert!(
        payload(0).get(BACKGROUND_END_KEY).is_none(),
        "the call is left alone"
    );
}

#[test]
fn turn_models_lists_non_estimated_turns_oldest_first() {
    let f = Fixture::new();
    let sid = f.add_session("models", 0);
    let other = f.add_session("other", 0);
    f.writer.flush().unwrap();
    let conn = rusqlite::Connection::open(&f.path).unwrap();
    let at = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
    let ts = |at: OffsetDateTime| {
        at.format(&time::format_description::well_known::Rfc3339)
            .unwrap()
    };
    let insert = |session: SessionId, provider: &str, model: &str, estimated: i64, at| {
        conn.execute(
            "INSERT INTO turn_usage (session_id, workspace_id, provider_id, model_id,
                input_tokens, output_tokens, cache_read_tokens, estimated, created_at)
             VALUES (?1, ?2, ?3, ?4, 1, 2, 3, ?5, ?6)",
            rusqlite::params![
                session.0.to_string(),
                f.ws.0.to_string(),
                provider,
                model,
                estimated,
                ts(at),
            ],
        )
        .unwrap();
    };
    insert(sid, "claude", "opus-4", 0, at + Duration::seconds(20));
    insert(sid, "claude", "sonnet-4", 0, at + Duration::seconds(10));
    insert(
        sid,
        "claude",
        "estimated-model",
        1,
        at + Duration::seconds(15),
    );
    insert(other, "codex", "gpt-5", 0, at);
    drop(conn);
    let models = block_on(f.reader.turn_models(sid)).unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].model_id, "sonnet-4");
    assert_eq!(models[1].model_id, "opus-4");
    assert_eq!(models[0].provider_id, ProviderId::Claude);
    assert_eq!(models[0].created_at, at + Duration::seconds(10));
    assert_eq!(models[1].created_at, at + Duration::seconds(20));
}

/// A session of `fx` in Claude with conversation `c1` and `n` messages.
fn claude_session(fx: &Fixture, n: i64) -> SessionId {
    let mut s = session(fx.ws, "switch", fx.base);
    s.provider_id = ProviderId::Claude;
    s.provider_session_id = (n > 0).then(|| "c1".into());
    let id = s.id;
    fx.writer.send(WriteOp::InsertSession(s)).unwrap();
    for seq in 1..=n {
        fx.writer
            .send(WriteOp::InsertMessage(message(
                id,
                seq,
                Role::User,
                "claude",
            )))
            .unwrap();
    }
    id
}

fn switch(fx: &Fixture, id: SessionId, provider_id: ProviderId) {
    fx.writer
        .send(WriteOp::SwitchProvider {
            session_id: id,
            provider_id,
            model_id: format!("{provider_id:?}-model"),
            effort: Effort::High,
        })
        .unwrap();
}

/// What a provider's `Started` stores.
fn started(fx: &Fixture, id: SessionId, conversation: &str) {
    fx.writer
        .send(WriteOp::UpdateSession {
            id,
            title: None,
            provider_session_id: Some(conversation.into()),
            model_id: None,
            effort: None,
            auto_mode: None,
            checks_enabled: None,
            checks_announced: None,
            instructed_session: Some(conversation.into()),
            preview_snippet: None,
            usage: None,
        })
        .unwrap();
}

fn state(fx: &Fixture, id: SessionId) -> (Session, Vec<Message>, xade_store::Conversations) {
    fx.writer.flush().unwrap();
    let (s, m) = block_on(fx.reader.load_session(id)).unwrap();
    (s, m, block_on(fx.reader.conversations(id)).unwrap())
}

#[test]
fn a_switch_parks_the_conversation_and_returning_hands_over_only_the_rest() {
    let fx = Fixture::new();
    let id = claude_session(&fx, 2);
    switch(&fx, id, ProviderId::Codex);
    let (s, messages, conv) = state(&fx, id);
    assert_eq!(
        (s.provider_id, s.provider_session_id, s.effort),
        (ProviderId::Codex, None, Effort::High)
    );
    assert_eq!(s.model_id, "Codex-model");
    assert_eq!(conv.handoff_after, Some(0), "Codex knows nothing yet");
    assert_eq!(conv.parked[0].provider_session_id, "c1");
    assert!(
        messages
            .iter()
            .all(|m| m.provider_id == Some(ProviderId::Claude)),
        "the earlier messages keep who they were written with"
    );

    started(&fx, id, "x1");
    fx.writer.send(WriteOp::HandoffDelivered(id)).unwrap();
    fx.writer
        .send(WriteOp::InsertMessage(message(id, 3, Role::User, "codex")))
        .unwrap();
    switch(&fx, id, ProviderId::Claude);
    let (s, messages, conv) = state(&fx, id);
    assert_eq!(s.provider_session_id.as_deref(), Some("c1"));
    assert_eq!(conv.handoff_after, Some(2), "Claude misses message 3 only");
    assert_eq!(conv.parked.len(), 1);
    assert_eq!(conv.parked[0].provider_session_id, "x1");
    assert_eq!(conv.parked[0].instructed_session.as_deref(), Some("x1"));
    assert_eq!(messages[2].provider_id, Some(ProviderId::Codex));
}

#[test]
fn a_hand_off_nobody_answered_is_passed_on_whole() {
    let fx = Fixture::new();
    let id = claude_session(&fx, 2);
    // Changed their mind without sending: nothing to hand over, nothing left behind.
    switch(&fx, id, ProviderId::Codex);
    switch(&fx, id, ProviderId::Claude);
    let (s, _, conv) = state(&fx, id);
    assert_eq!(s.provider_session_id.as_deref(), Some("c1"));
    assert_eq!(conv, xade_store::Conversations::default());

    // Codex started but never answered; the next provider still gets everything, and so does
    // Codex on a later return.
    switch(&fx, id, ProviderId::Codex);
    started(&fx, id, "x1");
    fx.writer
        .send(WriteOp::InsertMessage(message(id, 3, Role::User, "lost?")))
        .unwrap();
    switch(&fx, id, ProviderId::Grok);
    assert_eq!(state(&fx, id).2.handoff_after, Some(0));
    switch(&fx, id, ProviderId::Codex);
    let (s, _, conv) = state(&fx, id);
    assert_eq!(s.provider_session_id.as_deref(), Some("x1"));
    assert_eq!(conv.handoff_after, Some(0));
}

#[test]
fn a_conversations_cost_and_context_travel_with_it() {
    let fx = Fixture::new();
    let id = claude_session(&fx, 1);
    let spend = |cost_usd: f64| {
        fx.writer
            .send(WriteOp::ApplyTurnUsage {
                session_id: id,
                turn: UsageTotals {
                    context_tokens_used: 500,
                    context_window_max: 1000,
                    input_tokens: 10,
                    cost_usd,
                    ..UsageTotals::default()
                },
            })
            .unwrap()
    };
    spend(2.0);
    let before = state(&fx, id).0.usage.cost_usd;
    switch(&fx, id, ProviderId::Codex);
    assert_eq!(state(&fx, id).0.usage.context_tokens_used, 0);
    switch(&fx, id, ProviderId::Claude);
    assert_eq!(state(&fx, id).0.usage.context_tokens_used, 500);
    // Claude reports a running total: only what it grew by is new.
    spend(2.5);
    let grown = state(&fx, id).0.usage.cost_usd - before;
    assert!((grown - 0.5).abs() < 1e-9, "{grown}");
}

#[test]
fn an_empty_or_never_sent_session_has_nothing_to_hand_over() {
    let fx = Fixture::new();
    let id = claude_session(&fx, 0);
    switch(&fx, id, ProviderId::Codex);
    let (s, _, conv) = state(&fx, id);
    assert_eq!(s.provider_id, ProviderId::Codex);
    assert_eq!(conv, xade_store::Conversations::default());

    // A fork nobody wrote in yet keeps deriving its own hand-off from its copied history.
    let mut fork = session(fx.ws, "fork", fx.base);
    fork.provider_session_id = None;
    let fork_id = fork.id;
    let mut copied = message(fork_id, 1, Role::User, "copied");
    copied.provider_id = Some(ProviderId::Codex);
    fx.writer
        .send(WriteOp::InsertSessionWithMessages {
            session: fork,
            messages: vec![copied],
        })
        .unwrap();
    switch(&fx, fork_id, ProviderId::Grok);
    let (_, messages, conv) = state(&fx, fork_id);
    assert_eq!(conv.handoff_after, None);
    assert_eq!(messages[0].provider_id, Some(ProviderId::Codex));
}

#[test]
fn imported_and_team_sessions_never_switch() {
    let fx = Fixture::new();
    let mut s = session(fx.ws, "imported", fx.base);
    s.origin = SessionOrigin::ClaudeCode;
    s.provider_session_id = Some("theirs".into());
    let id = s.id;
    fx.writer.send(WriteOp::InsertSession(s)).unwrap();
    switch(&fx, id, ProviderId::Codex);
    assert_eq!(state(&fx, id).0.provider_id, ProviderId::Claude);
}

#[test]
fn an_import_skips_a_parked_conversation() {
    let fx = Fixture::new();
    let id = claude_session(&fx, 1);
    switch(&fx, id, ProviderId::Codex);
    fx.writer.flush().unwrap();
    let index = block_on(fx.reader.import_index(ProviderId::Claude)).unwrap();
    assert_eq!(index["c1"].id, id);
    assert_eq!(index["c1"].origin, SessionOrigin::Xade);

    let mut copy = session(fx.ws, "copy", fx.base);
    copy.origin = SessionOrigin::ClaudeCode;
    copy.provider_session_id = Some("c1".into());
    let copy_id = copy.id;
    fx.writer
        .send(WriteOp::ImportSession {
            session: copy,
            messages: vec![message(copy_id, 1, Role::User, "again")],
            workspace_root: "/tmp/import".into(),
        })
        .unwrap();
    fx.writer.flush().unwrap();
    assert!(block_on(fx.reader.load_session(copy_id)).is_err());
}

#[test]
fn a_rewind_forgets_only_the_conversations_that_hold_an_erased_message() {
    let fx = Fixture::new();
    let id = claude_session(&fx, 2);
    switch(&fx, id, ProviderId::Codex);
    started(&fx, id, "x1");
    fx.writer
        .send(WriteOp::InsertMessage(message(id, 3, Role::User, "codex")))
        .unwrap();
    // Codex never answered: it knows nothing, yet its transcript holds message 3.
    switch(&fx, id, ProviderId::Grok);
    fx.writer
        .send(WriteOp::TruncateSessionMessages {
            session_id: id,
            from_seq: 3,
        })
        .unwrap();
    let (_, messages, conv) = state(&fx, id);
    assert_eq!(messages.len(), 2);
    assert_eq!(conv.handoff_after, None, "a rewound session starts over");
    let left: Vec<&str> = conv
        .parked
        .iter()
        .map(|p| p.provider_session_id.as_str())
        .collect();
    assert_eq!(left, ["c1"]);
}

#[test]
fn a_backup_carries_parked_conversations_and_the_pending_hand_off() {
    let fx = Fixture::new();
    let id = claude_session(&fx, 2);
    switch(&fx, id, ProviderId::Codex);
    let (_, _, conv) = state(&fx, id);
    let backup = block_on(fx.reader.export_backup()).unwrap();

    let other = Fixture::new();
    let import = |backup| {
        let (reply, done) = std::sync::mpsc::channel();
        other
            .writer
            .send(WriteOp::ImportBackup { backup, reply })
            .unwrap();
        done.recv().unwrap().unwrap()
    };
    assert_eq!(import(backup.clone()).sessions_added, 1);
    assert_eq!(state(&other, id).2, conv);
    assert_eq!(import(backup.clone()).sessions_added, 0);

    // A file from before provider switching.
    let mut old = serde_json::to_value(&backup).unwrap();
    old.as_object_mut().unwrap().remove("parked");
    old.as_object_mut().unwrap().remove("handoffs");
    let old: xade_store::StoreBackup = serde_json::from_value(old).unwrap();
    assert!(old.parked.is_empty() && old.handoffs.is_empty());
}

#[test]
fn a_conversation_that_cannot_resume_starts_over_with_everything() {
    let fx = Fixture::new();
    let id = claude_session(&fx, 2);
    fx.writer.send(WriteOp::RestartConversation(id)).unwrap();
    let (s, _, conv) = state(&fx, id);
    assert_eq!(s.provider_session_id, None);
    assert_eq!(conv.handoff_after, Some(0));
    assert!(conv.parked[0].replaced);

    // Leaving and coming back takes the new one; the old one stays beside it, backups included.
    started(&fx, id, "c2");
    switch(&fx, id, ProviderId::Codex);
    state(&fx, id);
    let backup = block_on(fx.reader.export_backup()).unwrap();
    let kept: Vec<_> = backup
        .parked
        .iter()
        .map(|p| (p.provider_session_id.as_str(), p.replaced))
        .collect();
    assert_eq!(kept, [("c1", true), ("c2", false)]);
    switch(&fx, id, ProviderId::Claude);
    let (s, _, conv) = state(&fx, id);
    assert_eq!(s.provider_session_id.as_deref(), Some("c2"));
    assert_eq!(conv.parked.len(), 1);
    assert_eq!(conv.parked[0].provider_session_id, "c1");
}

#[test]
fn an_imported_session_gives_the_last_provider_only_without_an_xade_one() {
    let f = Fixture::new();
    let (_, mut op) = import_op(&f, "p1", "past", &["question"], 1);
    if let WriteOp::ImportSession { session, .. } = &mut op {
        session.provider_id = ProviderId::Codex;
        session.origin = SessionOrigin::Codex;
    }
    f.writer.send(op).unwrap();
    f.writer.flush().unwrap();
    let last = || block_on(f.reader.last_provider()).unwrap();
    assert_eq!(last(), Some(ProviderId::Codex));
    add_provider_session(&f, ProviderId::Claude, "opus", 1_000_000);
    f.writer.flush().unwrap();
    assert_eq!(last(), Some(ProviderId::Claude), "older, but Xade's own");
}

#[test]
fn a_solo_pick_is_the_next_choice_until_a_newer_session() {
    let f = Fixture::new();
    let pick = |provider, model: &str| {
        f.writer
            .send(WriteOp::SaveSoloPick {
                provider,
                model_id: model.into(),
                effort: Effort::High,
            })
            .unwrap();
        f.writer.flush().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    let choice = |p| block_on(f.reader.last_model_choice(p)).unwrap();
    assert!(block_on(f.reader.solo_pick()).unwrap().is_none());
    add_provider_session(&f, ProviderId::Claude, "opus", 30);
    pick(ProviderId::Claude, "sonnet");
    pick(ProviderId::Codex, "gpt");
    assert_eq!(
        block_on(f.reader.solo_pick()).unwrap(),
        Some(ProviderId::Codex)
    );
    let claude = choice(ProviderId::Claude).unwrap();
    assert_eq!((claude.0.as_str(), claude.1), ("sonnet", Effort::High));
    assert_eq!(
        choice(ProviderId::Codex).unwrap(),
        ("gpt".into(), Effort::High, false)
    );
    // A session used after the pick is the later choice; the picked provider stays.
    add_provider_session(&f, ProviderId::Codex, "gpt-mini", -1_000_000);
    f.writer.flush().unwrap();
    assert_eq!(choice(ProviderId::Codex).unwrap().0, "gpt-mini");
    pick(ProviderId::Claude, "haiku");
    assert_eq!(
        block_on(f.reader.solo_pick()).unwrap(),
        Some(ProviderId::Claude)
    );
}
