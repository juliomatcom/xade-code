//! Migrations, connection setup and the column encodings shared by reader and writer.

use std::path::Path;
use std::time::Duration;

use rusqlite::types::Type;
use rusqlite::{Connection, OpenFlags};
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};
use uuid::Uuid;
use xade_core::{
    Effort, MultiSessionId, ProviderId, QuotaKind, Role, SessionId, SessionOrigin, WorkspaceId,
};

use crate::StoreError;

/// Migrations in order; `PRAGMA user_version` is the count already applied.
const MIGRATIONS: &[&str] = &[
    V1, V2, V3, V4, V5, V6, V7, V8, V9, V10, V11, V12, V13, V14, V15, V16, V17, V18, V19, V20, V21,
    V22, V23, V24, V25,
];

/// Team roles on multi-sessions and requested teammates on rerouted broadcasts.
const V20: &str = "
ALTER TABLE multi_sessions ADD COLUMN roles TEXT;
ALTER TABLE team_messages ADD COLUMN requested TEXT;
";

/// The resolved team style on multi-sessions (`TeamStyle::key()`), nullable.
const V21: &str = "
ALTER TABLE multi_sessions ADD COLUMN style TEXT;
";

/// A Builder's worktree working folder and when it was last landed, both nullable.
const V22: &str = "
ALTER TABLE sessions ADD COLUMN worktree_path TEXT;
ALTER TABLE sessions ADD COLUMN worktree_landed_at TEXT;
";

/// Inline instructions typed for a one-off chat (not a saved team's file), nullable.
const V23: &str = "
ALTER TABLE multi_sessions ADD COLUMN instructions TEXT;
";

/// The model and thinking level picked for the next solo session, one row per provider; the newest
/// row is the picked provider.
const V25: &str = "
CREATE TABLE solo_picks (
    provider_id TEXT PRIMARY KEY,
    model_id TEXT NOT NULL,
    effort TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
";

/// Automatic complementary check runs, one row per turn anchor message.
const V24: &str = "
CREATE TABLE turn_checks (
    anchor_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    id TEXT NOT NULL,
    command TEXT NOT NULL,
    exit_code INTEGER,
    output TEXT NOT NULL,
    started_at TEXT NOT NULL,
    ended_at TEXT NOT NULL,
    tree_print TEXT,
    output_cut INTEGER NOT NULL DEFAULT 0,
    branch TEXT
);
CREATE INDEX turn_checks_session ON turn_checks(session_id);
";

pub const SCHEMA_VERSION: u32 = MIGRATIONS.len() as u32;

/// The conversations a session left in other providers, one per provider (besides those `replaced`
/// by a new one, never resumed again), and how far the current one is behind: `handoff_after_seq`
/// is the last message it knows until it answers the hand-off of the later ones (0: it knows
/// none), `NULL` when it is up to date.
const V19: &str = "
CREATE TABLE parked_conversations (
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    provider_id TEXT NOT NULL,
    provider_session_id TEXT NOT NULL,
    seen_seq INTEGER NOT NULL,
    last_seq INTEGER NOT NULL,
    instructed_session TEXT,
    checks_announced INTEGER NOT NULL,
    reported_cost_usd REAL,
    context_tokens_used INTEGER NOT NULL,
    context_window_max INTEGER NOT NULL,
    sent_model_id TEXT NOT NULL,
    sent_effort TEXT NOT NULL,
    replaced INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (provider_id, provider_session_id)
);
CREATE UNIQUE INDEX parked_session_provider
    ON parked_conversations(session_id, provider_id) WHERE replaced = 0;
CREATE INDEX parked_session ON parked_conversations(session_id);
ALTER TABLE sessions ADD COLUMN handoff_after_seq INTEGER;
";

/// Local reruns of check commands, one row per `(session_id, command)`.
const V17: &str = "
CREATE TABLE IF NOT EXISTS check_runs (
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
";

/// The git branch of a local check run's folder, when known.
const V18: &str = "
ALTER TABLE check_runs ADD COLUMN branch TEXT;
";

/// Whether a message starts an autonomous turn (started by the provider without a user prompt).
const V16: &str = "
ALTER TABLE messages ADD COLUMN starts_turn INTEGER NOT NULL DEFAULT 0;
";

/// The provider conversation that has received the session's top instructions.
const V15: &str = "
ALTER TABLE sessions ADD COLUMN instructed_session TEXT;
";

/// Checks on/off per session and the state its conversation last heard; older rows are on.
const V14: &str = "
ALTER TABLE sessions ADD COLUMN checks_enabled INTEGER NOT NULL DEFAULT 1;
ALTER TABLE sessions ADD COLUMN checks_announced INTEGER NOT NULL DEFAULT 1;
";

/// Archived sessions and multi-sessions are hidden from default lists but stay searchable.
const V13: &str = "
ALTER TABLE sessions ADD COLUMN archived INTEGER NOT NULL DEFAULT 0;
ALTER TABLE multi_sessions ADD COLUMN archived INTEGER NOT NULL DEFAULT 0;
";

/// `is_pinned` was never used; it becomes `is_open` and only the most recently opened
/// workspace stays in the sidebar.
const V3: &str = "
ALTER TABLE workspaces RENAME COLUMN is_pinned TO is_open;
UPDATE workspaces SET is_open = 1
 WHERE id = (SELECT id FROM workspaces ORDER BY last_opened_at DESC LIMIT 1);
";

/// Model and effort of the last sent message, so the context-cost warning survives a restart.
const V4: &str = "
ALTER TABLE sessions ADD COLUMN sent_model_id TEXT NOT NULL DEFAULT '';
ALTER TABLE sessions ADD COLUMN sent_effort TEXT NOT NULL DEFAULT 'default';
UPDATE sessions SET sent_model_id = model_id, sent_effort = effort;
";

/// The provider that wrote a message when it is not its session's (a fork's copied history).
const V5: &str = "
ALTER TABLE messages ADD COLUMN provider_id TEXT;
";

/// Copilot and Grok count cache reads as input too; they were stored in both columns.
const V12: &str = "
UPDATE sessions SET input_tokens = MAX(input_tokens - cache_read_tokens, 0)
    WHERE provider_id IN ('copilot', 'grok');
UPDATE turn_usage SET input_tokens = MAX(input_tokens - cache_read_tokens, 0)
    WHERE provider_id IN ('copilot', 'grok');
";

/// One row per finished turn of a Xade Code session, kept when its session is deleted. A `NULL` cost is one the provider
/// did not report. Tokens spent before this table existed are spread over the days each session
/// was active, by its share of messages, and marked `estimated`.
///
/// `reported_cost_usd` is the running total the provider last reported for the conversation, so a
/// turn's cost is the increase; `NULL` when unknown. `cost_usd` from before it added that total
/// again on every turn, so it is too high and is not carried over.
const V11: &str = "
ALTER TABLE sessions ADD COLUMN reported_cost_usd REAL;
UPDATE sessions SET reported_cost_usd = 0 WHERE provider_session_id IS NULL;

CREATE TABLE turn_usage (
    id INTEGER PRIMARY KEY,
    session_id TEXT NOT NULL,
    workspace_id TEXT NOT NULL,
    provider_id TEXT NOT NULL,
    model_id TEXT NOT NULL,
    input_tokens INTEGER NOT NULL,
    output_tokens INTEGER NOT NULL,
    cache_read_tokens INTEGER NOT NULL,
    cost_usd REAL,
    estimated INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
);
CREATE INDEX turn_usage_created ON turn_usage(created_at);

INSERT INTO turn_usage (session_id, workspace_id, provider_id, model_id, input_tokens,
    output_tokens, cache_read_tokens, estimated, created_at)
SELECT s.id, s.workspace_id, s.provider_id, s.model_id,
    CAST(ROUND(s.input_tokens * d.share) AS INTEGER),
    CAST(ROUND(s.output_tokens * d.share) AS INTEGER),
    CAST(ROUND(s.cache_read_tokens * d.share) AS INTEGER),
    1, d.at
FROM sessions s JOIN (
    SELECT m.session_id AS id, MAX(m.created_at) AS at,
        COUNT(*) * 1.0 / SUM(COUNT(*)) OVER (PARTITION BY m.session_id) AS share
    FROM messages m JOIN sessions o ON o.id = m.session_id
    WHERE m.role IN ('assistant', 'tool_call') AND m.created_at >= o.created_at
    GROUP BY m.session_id, substr(m.created_at, 1, 10)
) d ON d.id = s.id
WHERE s.origin = 'xade' AND s.input_tokens + s.output_tokens + s.cache_read_tokens > 0;
";

/// How the scheduled run that started a session is going or ended: `running`, `success`,
/// `blocked` or `failed`; `NULL` for every other session.
const V10: &str = "
ALTER TABLE sessions ADD COLUMN schedule_status TEXT;
";

/// The members a directed broadcast reached: comma-separated handles, `NULL` for the whole team
/// (and for every older row).
const V9: &str = "
ALTER TABLE team_messages ADD COLUMN targets TEXT;
";

/// How a user's Team prompt reached members that were mid-turn: `queued` or `steered`, `NULL`
/// when none was busy (and for every older row).
const V8: &str = "
ALTER TABLE team_messages ADD COLUMN delivery TEXT;
";

/// The saved team a multi-session was started from or saved as. Teams live in files, so there is
/// no reference to enforce: an id without a team is a one-off.
const V7: &str = "
ALTER TABLE multi_sessions ADD COLUMN team_id TEXT;
";

/// Multi-session teams, member links on sessions, broadcast attribution on messages, and team feed.
const V6: &str = "
CREATE TABLE multi_sessions (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    preview_snippet TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX multi_sessions_workspace_updated ON multi_sessions(workspace_id, updated_at DESC);
CREATE INDEX multi_sessions_updated ON multi_sessions(updated_at DESC);

ALTER TABLE sessions ADD COLUMN multi_session_id TEXT REFERENCES multi_sessions(id) ON DELETE CASCADE;
ALTER TABLE sessions ADD COLUMN agent_handle TEXT;
ALTER TABLE sessions ADD COLUMN member_order INTEGER NOT NULL DEFAULT 0;
CREATE INDEX sessions_multi ON sessions(multi_session_id) WHERE multi_session_id IS NOT NULL;
CREATE UNIQUE INDEX sessions_multi_handle ON sessions(multi_session_id, agent_handle)
    WHERE multi_session_id IS NOT NULL;

ALTER TABLE messages ADD COLUMN sender_handle TEXT;

CREATE TABLE team_messages (
    id TEXT PRIMARY KEY,
    multi_session_id TEXT NOT NULL REFERENCES multi_sessions(id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('user', 'broadcast')),
    target_handle TEXT,
    sender_handle TEXT,
    sender_provider TEXT,
    content_text TEXT NOT NULL,
    created_at TEXT NOT NULL,
    UNIQUE(multi_session_id, seq)
);

-- Keep member sessions out of search_index; multi-sessions are indexed via multi_sessions and team_messages.
DROP TRIGGER sessions_search_ai;
DROP TRIGGER sessions_search_au;
DROP TRIGGER messages_search_ai;

CREATE TRIGGER sessions_search_ai AFTER INSERT ON sessions
WHEN new.multi_session_id IS NULL
BEGIN
    INSERT INTO search_index(text, session_id, source)
    VALUES (new.title, new.id, 'title');
END;

CREATE TRIGGER sessions_search_au AFTER UPDATE OF title ON sessions
WHEN new.multi_session_id IS NULL AND old.title <> new.title
BEGIN
    DELETE FROM search_index WHERE session_id = old.id AND source = 'title';
    INSERT INTO search_index(text, session_id, source)
    VALUES (new.title, new.id, 'title');
END;

CREATE TRIGGER messages_search_ai AFTER INSERT ON messages
WHEN new.role IN ('user', 'assistant') AND new.content_text <> ''
  AND EXISTS (SELECT 1 FROM sessions WHERE id = new.session_id AND multi_session_id IS NULL)
BEGIN
    INSERT INTO search_index(text, session_id, source)
    VALUES (new.content_text, new.session_id, 'msg');
END;

CREATE TRIGGER multi_sessions_search_ai AFTER INSERT ON multi_sessions
BEGIN
    INSERT INTO search_index(text, session_id, source)
    VALUES (new.title, new.id, 'multi_title');
END;

CREATE TRIGGER multi_sessions_search_au AFTER UPDATE OF title ON multi_sessions
WHEN old.title <> new.title
BEGIN
    DELETE FROM search_index WHERE session_id = old.id AND source = 'multi_title';
    INSERT INTO search_index(text, session_id, source)
    VALUES (new.title, new.id, 'multi_title');
END;

CREATE TRIGGER multi_sessions_search_ad AFTER DELETE ON multi_sessions
BEGIN
    DELETE FROM search_index WHERE session_id = old.id;
END;

CREATE TRIGGER team_messages_search_ai AFTER INSERT ON team_messages
WHEN new.content_text <> ''
BEGIN
    INSERT INTO search_index(text, session_id, source)
    VALUES (new.content_text, new.multi_session_id, 'multi_msg');
END;
";

const V1: &str = "
CREATE TABLE workspaces (
    id TEXT PRIMARY KEY,
    root_path TEXT NOT NULL UNIQUE,
    display_name TEXT NOT NULL,
    last_opened_at TEXT NOT NULL,
    is_pinned INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE sessions (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    provider_id TEXT NOT NULL,
    provider_session_id TEXT,
    title TEXT NOT NULL,
    preview_snippet TEXT NOT NULL DEFAULT '',
    model_id TEXT NOT NULL,
    effort TEXT NOT NULL,
    auto_mode INTEGER NOT NULL DEFAULT 0,
    context_tokens_used INTEGER NOT NULL DEFAULT 0,
    context_window_max INTEGER NOT NULL DEFAULT 0,
    input_tokens INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0,
    cache_read_tokens INTEGER NOT NULL DEFAULT 0,
    cost_usd REAL NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX sessions_workspace_updated ON sessions(workspace_id, updated_at DESC);
CREATE INDEX sessions_updated ON sessions(updated_at DESC);

CREATE TABLE messages (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    role TEXT NOT NULL,
    content_text TEXT NOT NULL,
    thinking_text TEXT,
    tool_name TEXT,
    tool_use_id TEXT,
    tool_payload_json TEXT,
    is_error INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    UNIQUE(session_id, seq)
);

CREATE VIRTUAL TABLE search_index USING fts5(
    text, session_id UNINDEXED, source UNINDEXED, tokenize='trigram'
);

CREATE TRIGGER messages_search_ai AFTER INSERT ON messages
WHEN new.role IN ('user', 'assistant') AND new.content_text <> ''
BEGIN
    INSERT INTO search_index(text, session_id, source)
    VALUES (new.content_text, new.session_id, 'msg');
END;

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

CREATE TRIGGER sessions_search_ad AFTER DELETE ON sessions
BEGIN
    DELETE FROM search_index WHERE session_id = old.id;
END;
";

const V2: &str = "
ALTER TABLE sessions ADD COLUMN origin TEXT NOT NULL DEFAULT 'xade';
CREATE UNIQUE INDEX sessions_provider_session ON sessions(provider_id, provider_session_id)
    WHERE provider_session_id IS NOT NULL;
CREATE TABLE quota (
    kind TEXT PRIMARY KEY,
    utilization_pct REAL NOT NULL,
    resets_at TEXT,
    updated_at TEXT NOT NULL
);
";

fn set_pragmas(conn: &Connection) -> rusqlite::Result<()> {
    conn.busy_timeout(Duration::from_millis(5000))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    Ok(())
}

/// Opens (creating if needed) the write connection and brings the schema up to date.
pub(crate) fn open_writer(path: &Path) -> Result<Connection, StoreError> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let mut conn = Connection::open(path)?;
    set_pragmas(&conn)?;
    migrate(&mut conn)?;
    Ok(conn)
}

/// Opens a query-only connection to a database the writer has already created.
pub(crate) fn open_reader(path: &Path) -> Result<Connection, StoreError> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(Duration::from_millis(5000))?;
    conn.pragma_update(None, "query_only", "ON")?;
    Ok(conn)
}

pub(crate) fn migrate(conn: &mut Connection) -> Result<(), StoreError> {
    let current: u32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if current > SCHEMA_VERSION {
        return Err(StoreError::SchemaTooNew {
            found: current,
            supported: SCHEMA_VERSION,
        });
    }
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", i as u32 + 1)?;
        tx.commit()?;
    }
    Ok(())
}

// Column encodings.

/// Fixed-width UTC RFC3339 so TEXT ordering matches time ordering.
pub(crate) fn fmt_ts(t: OffsetDateTime) -> String {
    let t = t.to_offset(UtcOffset::UTC);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:06}Z",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute(),
        t.second(),
        t.microsecond()
    )
}

fn conversion_error(
    idx: usize,
    e: impl std::error::Error + Send + Sync + 'static,
) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(idx, Type::Text, Box::new(e))
}

pub(crate) fn parse_ts(idx: usize, s: &str) -> rusqlite::Result<OffsetDateTime> {
    OffsetDateTime::parse(s, &Rfc3339).map_err(|e| conversion_error(idx, e))
}

pub(crate) fn parse_uuid(idx: usize, s: &str) -> rusqlite::Result<Uuid> {
    Uuid::parse_str(s).map_err(|e| conversion_error(idx, e))
}

pub(crate) fn session_id(idx: usize, s: &str) -> rusqlite::Result<SessionId> {
    parse_uuid(idx, s).map(SessionId)
}

pub(crate) fn multi_session_id(idx: usize, s: &str) -> rusqlite::Result<MultiSessionId> {
    parse_uuid(idx, s).map(MultiSessionId)
}

pub(crate) fn workspace_id(idx: usize, s: &str) -> rusqlite::Result<WorkspaceId> {
    parse_uuid(idx, s).map(WorkspaceId)
}

pub(crate) fn provider_str(p: ProviderId) -> &'static str {
    match p {
        ProviderId::Claude => "claude",
        ProviderId::Antigravity => "antigravity",
        ProviderId::Codex => "codex",
        ProviderId::OpenCode => "opencode",
        ProviderId::Grok => "grok",
        ProviderId::Copilot => "copilot",
        ProviderId::Local => "local",
    }
}

pub(crate) fn parse_provider(idx: usize, s: &str) -> rusqlite::Result<ProviderId> {
    match s {
        "claude" => Ok(ProviderId::Claude),
        "antigravity" => Ok(ProviderId::Antigravity),
        "codex" => Ok(ProviderId::Codex),
        "opencode" => Ok(ProviderId::OpenCode),
        "grok" => Ok(ProviderId::Grok),
        "copilot" => Ok(ProviderId::Copilot),
        "local" => Ok(ProviderId::Local),
        other => Err(conversion_error(idx, UnknownValue(other.to_string()))),
    }
}

pub(crate) fn effort_str(e: Effort) -> &'static str {
    match e {
        Effort::Default => "default",
        Effort::Low => "low",
        Effort::Medium => "medium",
        Effort::High => "high",
        Effort::XHigh => "xhigh",
        Effort::Max => "max",
    }
}

pub(crate) fn parse_effort(idx: usize, s: &str) -> rusqlite::Result<Effort> {
    match s {
        "default" => Ok(Effort::Default),
        "low" => Ok(Effort::Low),
        "medium" => Ok(Effort::Medium),
        "high" => Ok(Effort::High),
        "xhigh" => Ok(Effort::XHigh),
        "max" => Ok(Effort::Max),
        other => Err(conversion_error(idx, UnknownValue(other.to_string()))),
    }
}

pub(crate) fn role_str(r: Role) -> &'static str {
    match r {
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::ToolCall => "tool_call",
        Role::ToolResult => "tool_result",
        Role::System => "system",
    }
}

pub(crate) fn parse_role(idx: usize, s: &str) -> rusqlite::Result<Role> {
    match s {
        "user" => Ok(Role::User),
        "assistant" => Ok(Role::Assistant),
        "tool_call" => Ok(Role::ToolCall),
        "tool_result" => Ok(Role::ToolResult),
        "system" => Ok(Role::System),
        other => Err(conversion_error(idx, UnknownValue(other.to_string()))),
    }
}

pub(crate) fn origin_str(o: SessionOrigin) -> &'static str {
    match o {
        SessionOrigin::Xade => "xade",
        SessionOrigin::ClaudeCode => "claude_code",
        SessionOrigin::Codex => "codex",
    }
}

pub(crate) fn parse_origin(idx: usize, s: &str) -> rusqlite::Result<SessionOrigin> {
    match s {
        "xade" => Ok(SessionOrigin::Xade),
        "claude_code" => Ok(SessionOrigin::ClaudeCode),
        "codex" => Ok(SessionOrigin::Codex),
        other => Err(conversion_error(idx, UnknownValue(other.to_string()))),
    }
}

pub(crate) fn quota_kind_str(k: QuotaKind) -> &'static str {
    match k {
        QuotaKind::FiveHour => "five_hour",
        QuotaKind::SevenDay => "seven_day",
    }
}

pub(crate) fn parse_quota_kind(idx: usize, s: &str) -> rusqlite::Result<QuotaKind> {
    match s {
        "five_hour" => Ok(QuotaKind::FiveHour),
        "seven_day" => Ok(QuotaKind::SevenDay),
        other => Err(conversion_error(idx, UnknownValue(other.to_string()))),
    }
}

pub(crate) fn unknown_value(idx: usize, value: String) -> rusqlite::Error {
    conversion_error(idx, UnknownValue(value))
}

pub(crate) fn to_i64(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

pub(crate) fn to_u64(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

#[derive(Debug, thiserror::Error)]
#[error("unknown stored value: {0}")]
struct UnknownValue(String);

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn v1_database_upgrades_with_existing_sessions_defaulting_to_xade() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(V1).unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
        conn.execute_batch(
            "INSERT INTO workspaces VALUES ('w', '/p', 'p', 't', 0);
             INSERT INTO sessions (id, workspace_id, provider_id, provider_session_id, title, model_id,
                effort, created_at, updated_at)
             VALUES ('s', 'w', 'claude', 'abc', 't', 'sonnet', 'default', 't', 't');",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let origin: String = conn
            .query_row("SELECT origin FROM sessions WHERE id = 's'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(origin, "xade");
        conn.execute_batch("SELECT * FROM quota").unwrap();
        let v: u32 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(v, SCHEMA_VERSION);
    }

    #[test]
    fn v11_spreads_past_tokens_over_the_days_a_session_was_active() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..10] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 10).unwrap();
        conn.execute_batch(
            "INSERT INTO workspaces VALUES ('w', '/p', 'p', 't', 0);
             INSERT INTO sessions (id, workspace_id, provider_id, provider_session_id, title,
                model_id, effort, input_tokens, output_tokens, cost_usd, created_at, updated_at)
             VALUES ('s', 'w', 'claude', 'abc', 't', 'opus', 'default', 400, 40, 99,
                '2026-01-01T00:00:00Z', '2026-01-02T00:00:00Z');
             INSERT INTO messages (id, session_id, seq, role, content_text, created_at) VALUES
                ('a', 's', 1, 'assistant', '', '2025-12-31T10:00:00Z'),
                ('b', 's', 2, 'user', '', '2026-01-01T10:00:00Z'),
                ('c', 's', 3, 'assistant', '', '2026-01-01T11:00:00Z'),
                ('d', 's', 4, 'tool_call', '', '2026-01-02T10:00:00Z'),
                ('e', 's', 5, 'tool_call', '', '2026-01-02T11:00:00Z'),
                ('f', 's', 6, 'assistant', '', '2026-01-02T12:00:00Z');",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let rows: Vec<(String, i64, i64, Option<f64>, bool)> = conn
            .prepare(
                "SELECT created_at, input_tokens, output_tokens, cost_usd, estimated
                 FROM turn_usage ORDER BY created_at",
            )
            .unwrap()
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            rows,
            [
                ("2026-01-01T11:00:00Z".into(), 100, 10, None, true),
                ("2026-01-02T12:00:00Z".into(), 300, 30, None, true),
            ]
        );
        let known: Option<f64> = conn
            .query_row("SELECT reported_cost_usd FROM sessions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(known, None);
    }

    #[test]
    fn v12_takes_cache_reads_out_of_copilot_and_grok_input() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..11] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 11).unwrap();
        conn.execute_batch("INSERT INTO workspaces VALUES ('w', '/p', 'p', 't', 0);")
            .unwrap();
        for provider in ["grok", "copilot", "codex"] {
            conn.execute_batch(&format!(
                "INSERT INTO sessions (id, workspace_id, provider_id, title, model_id, effort,
                    input_tokens, cache_read_tokens, created_at, updated_at)
                 VALUES ('{provider}', 'w', '{provider}', 't', 'm', 'default', 100, 40, 't', 't');
                 INSERT INTO turn_usage (session_id, workspace_id, provider_id, model_id,
                    input_tokens, output_tokens, cache_read_tokens, created_at)
                 VALUES ('{provider}', 'w', '{provider}', 'm', 100, 1, 40, 't');"
            ))
            .unwrap();
        }
        migrate(&mut conn).unwrap();
        for (provider, input) in [("grok", 60), ("copilot", 60), ("codex", 100)] {
            for table in ["sessions", "turn_usage"] {
                let got: i64 = conn
                    .query_row(
                        &format!("SELECT input_tokens FROM {table} WHERE provider_id = ?1"),
                        [provider],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(got, input, "{provider} {table}");
            }
        }
    }

    #[test]
    fn v20_adds_roles_and_requested_without_changing_existing_rows() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..19] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 19).unwrap();
        conn.execute_batch(
            "INSERT INTO workspaces VALUES ('w', '/p', 'p', 't', 0);
             INSERT INTO multi_sessions (id, workspace_id, title, preview_snippet,
                created_at, updated_at, team_id, archived)
             VALUES ('m', 'w', 'team', 'preview', '2026-01-01T00:00:00Z',
                '2026-01-02T00:00:00Z', NULL, 1);
             INSERT INTO team_messages (id, multi_session_id, seq, kind, target_handle,
                sender_handle, sender_provider, content_text, created_at, delivery, targets)
             VALUES ('t1', 'm', 1, 'broadcast', NULL, 'opus-1', 'claude', 'hi',
                '2026-01-01T00:00:00Z', 'steered', 'neon-1');",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let multi: (String, String, String, i64, Option<String>) = conn
            .query_row(
                "SELECT title, preview_snippet, created_at, archived, roles
                 FROM multi_sessions WHERE id = 'm'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
        assert_eq!(
            multi,
            (
                "team".into(),
                "preview".into(),
                "2026-01-01T00:00:00Z".into(),
                1,
                None
            )
        );
        let message: (String, String, Option<String>, Option<String>) = conn
            .query_row(
                "SELECT content_text, created_at, delivery, requested
                 FROM team_messages WHERE id = 't1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(
            message,
            (
                "hi".into(),
                "2026-01-01T00:00:00Z".into(),
                Some("steered".into()),
                None
            )
        );
    }

    #[test]
    fn v22_adds_worktree_columns_without_changing_existing_rows() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..21] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 21).unwrap();
        conn.execute_batch(
            "INSERT INTO workspaces VALUES ('w', '/p', 'p', 't', 0);
             INSERT INTO sessions (id, workspace_id, provider_id, provider_session_id, title,
                model_id, effort, created_at, updated_at)
             VALUES ('s', 'w', 'claude', 'c1', 'title', 'm', 'default', 't', 't');",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let row: (String, Option<String>, Option<String>) = conn
            .query_row(
                "SELECT title, worktree_path, worktree_landed_at FROM sessions WHERE id = 's'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(row, ("title".into(), None, None));
    }

    #[test]
    fn v23_adds_inline_instructions_without_changing_existing_rows() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..22] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 22).unwrap();
        conn.execute_batch(
            "INSERT INTO workspaces VALUES ('w', '/p', 'p', 't', 0);
             INSERT INTO multi_sessions (id, workspace_id, title, preview_snippet,
                created_at, updated_at, team_id, archived, roles, style)
             VALUES ('m', 'w', 'team', 'preview', '2026-01-01T00:00:00Z',
                '2026-01-02T00:00:00Z', NULL, 0, '[]', 'lead_directs');",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let row: (String, Option<String>, Option<String>) = conn
            .query_row(
                "SELECT title, style, instructions FROM multi_sessions WHERE id = 'm'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(row, ("team".into(), Some("lead_directs".into()), None));
    }

    #[test]
    fn v24_adds_turn_checks_without_changing_existing_rows() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..23] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 23).unwrap();
        conn.execute_batch(
            "INSERT INTO workspaces VALUES ('w', '/p', 'p', 't', 0);
             INSERT INTO multi_sessions (id, workspace_id, title, preview_snippet,
                created_at, updated_at, team_id, archived, roles, style, instructions)
             VALUES ('m', 'w', 'team', 'preview', '2026-01-01T00:00:00Z',
                '2026-01-02T00:00:00Z', NULL, 0, '[]', 'lead_directs', 'inline');",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let v: u32 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(v, SCHEMA_VERSION);
        let row: (String, Option<String>, Option<String>) = conn
            .query_row(
                "SELECT title, style, instructions FROM multi_sessions WHERE id = 'm'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            row,
            (
                "team".into(),
                Some("lead_directs".into()),
                Some("inline".into())
            )
        );
        conn.execute_batch(
            "INSERT INTO sessions (id, workspace_id, provider_id, title, model_id, effort,
                created_at, updated_at)
             VALUES ('s', 'w', 'claude', 't', 'm', 'default', 't', 't');
             INSERT INTO turn_checks (anchor_id, session_id, id, command, output, started_at,
                ended_at)
             VALUES ('a', 's', 'r', 'xade check a.md', 'xade-check: ok files=1', 't', 't');",
        )
        .unwrap();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM turn_checks WHERE session_id = 's'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn v21_adds_style_without_changing_existing_rows() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..20] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 20).unwrap();
        conn.execute_batch(
            "INSERT INTO workspaces VALUES ('w', '/p', 'p', 't', 0);
             INSERT INTO multi_sessions (id, workspace_id, title, preview_snippet,
                created_at, updated_at, team_id, archived, roles)
             VALUES ('m', 'w', 'team', 'preview', '2026-01-01T00:00:00Z',
                '2026-01-02T00:00:00Z', NULL, 1, '[]');",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let row: (String, String, String, i64, Option<String>, Option<String>) = conn
            .query_row(
                "SELECT title, preview_snippet, created_at, archived, roles, style
                 FROM multi_sessions WHERE id = 'm'",
                [],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(
            row,
            (
                "team".into(),
                "preview".into(),
                "2026-01-01T00:00:00Z".into(),
                1,
                Some("[]".into()),
                None
            )
        );
    }

    #[test]
    fn v19_leaves_existing_sessions_with_nothing_to_hand_off() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..18] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 18).unwrap();
        conn.execute_batch(
            "INSERT INTO workspaces VALUES ('w', '/p', 'p', 't', 0);
             INSERT INTO sessions (id, workspace_id, provider_id, provider_session_id, title,
                model_id, effort, created_at, updated_at)
             VALUES ('s', 'w', 'claude', 'c1', 't', 'm', 'default', 't', 't');",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let row: (String, Option<i64>, i64) = conn
            .query_row(
                "SELECT provider_session_id, handoff_after_seq,
                    (SELECT COUNT(*) FROM parked_conversations) FROM sessions",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(row, ("c1".into(), None, 0));
    }

    #[test]
    fn v13_marks_existing_sessions_and_multi_sessions_unarchived() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..12] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 12).unwrap();
        conn.execute_batch(
            "INSERT INTO workspaces VALUES ('w', '/p', 'p', 't', 0);
             INSERT INTO sessions (id, workspace_id, provider_id, title, model_id, effort,
                created_at, updated_at)
             VALUES ('s', 'w', 'claude', 't', 'm', 'default', 't', 't');
             INSERT INTO multi_sessions (id, workspace_id, title, created_at, updated_at)
             VALUES ('m', 'w', 'team', 't', 't');",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let session: bool = conn
            .query_row("SELECT archived FROM sessions WHERE id = 's'", [], |r| {
                r.get(0)
            })
            .unwrap();
        let multi: bool = conn
            .query_row(
                "SELECT archived FROM multi_sessions WHERE id = 'm'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!session);
        assert!(!multi);
    }

    #[test]
    fn v6_multi_sessions_upgrade_as_one_offs() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..6] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 6).unwrap();
        conn.execute_batch(
            "INSERT INTO workspaces VALUES ('w', '/p', 'p', 't', 0);
             INSERT INTO multi_sessions (id, workspace_id, title, created_at, updated_at)
             VALUES ('m', 'w', 'old team', 't', 't');",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let team: Option<String> = conn
            .query_row(
                "SELECT team_id FROM multi_sessions WHERE id = 'm'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(team, None);
    }

    #[test]
    fn v7_team_messages_upgrade_without_a_delivery() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..7] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 7).unwrap();
        conn.execute_batch(
            "INSERT INTO workspaces VALUES ('w', '/p', 'p', 't', 0);
             INSERT INTO multi_sessions (id, workspace_id, title, created_at, updated_at)
             VALUES ('m', 'w', 'team', 't', 't');
             INSERT INTO team_messages (id, multi_session_id, seq, kind, content_text, created_at)
             VALUES ('t1', 'm', 1, 'user', 'hi', 't');",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let delivery: Option<String> = conn
            .query_row(
                "SELECT delivery FROM team_messages WHERE id = 't1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(delivery, None);
    }

    #[test]
    fn v9_team_messages_upgrade_without_targets() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..8] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 8).unwrap();
        conn.execute_batch(
            "INSERT INTO workspaces VALUES ('w', '/p', 'p', 't', 0);
             INSERT INTO multi_sessions (id, workspace_id, title, created_at, updated_at)
             VALUES ('m', 'w', 'team', 't', 't');
             INSERT INTO team_messages (id, multi_session_id, seq, kind, content_text, created_at)
             VALUES ('t1', 'm', 1, 'broadcast', 'hi', 't');",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let targets: Option<String> = conn
            .query_row(
                "SELECT targets FROM team_messages WHERE id = 't1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(targets, None);
    }

    #[test]
    fn v3_keeps_only_the_most_recent_workspace_open() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(V1).unwrap();
        conn.execute_batch(V2).unwrap();
        conn.pragma_update(None, "user_version", 2).unwrap();
        conn.execute_batch(
            "INSERT INTO workspaces VALUES ('old', '/a', 'a', '2026-01-01T00:00:00Z', 0);
             INSERT INTO workspaces VALUES ('new', '/b', 'b', '2026-02-01T00:00:00Z', 0);",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let open: Vec<String> = conn
            .prepare("SELECT id FROM workspaces WHERE is_open = 1")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(open, ["new"]);
    }
}
