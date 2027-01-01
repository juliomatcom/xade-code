//! Read side: one query-only connection behind a mutex, async via `spawn_blocking`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rusqlite::{params, Connection, OptionalExtension, Row};
use time::OffsetDateTime;
use xade_core::{
    Delivery, Effort, LocalCheckRun, Message, MultiMemberBadge, MultiSession, MultiSessionId,
    ProviderId, QuotaWindow, ScheduleStatus, Session, SessionId, SessionOrigin, TeamId,
    TeamMessage, TeamMessageKind, TeamStyle, TurnCheckRun, TurnModel, UsageTotals, Workspace,
    WorkspaceId,
};

use crate::schema::{self, to_u64};
use crate::{
    search, CardTarget, Conversations, Page, ParkedConversation, SessionCard, StoreBackup,
    StoreError,
};

/// A stored session that has a `provider_session_id`, as the importer sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportRef {
    pub id: SessionId,
    pub origin: SessionOrigin,
    pub updated_at: OffsetDateTime,
}

/// A multi-session with its ordered member sessions (and each member's history) plus the shared
/// Team feed.
#[derive(Debug, Clone)]
pub struct LoadedMultiSession {
    pub multi: MultiSession,
    pub members: Vec<(Session, Vec<Message>)>,
    pub team_messages: Vec<TeamMessage>,
}

#[derive(Clone)]
pub struct StoreReader {
    conn: Arc<Mutex<Connection>>,
    path: PathBuf,
}

impl StoreReader {
    /// The database must already exist (open the writer first).
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        Ok(Self {
            conn: Arc::new(Mutex::new(schema::open_reader(path)?)),
            path: path.to_path_buf(),
        })
    }

    /// File sizes, pragmas, tables and foreign keys of the database, for the Database window.
    pub async fn db_stats(&self) -> Result<crate::DbStats, StoreError> {
        let path = self.path.clone();
        self.with_conn(move |c| crate::stats::db_stats(c, &path))
            .await
    }

    /// What was used in the last `days` days, for the Usage window.
    pub async fn usage(&self, days: u32) -> Result<crate::UsageReport, StoreError> {
        self.with_conn(move |c| crate::usage::usage(c, days)).await
    }

    async fn with_conn<T, F>(&self, f: F) -> Result<T, StoreError>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T, StoreError> + Send + 'static,
    {
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let guard = conn.lock().unwrap_or_else(|e| e.into_inner());
            f(&guard)
        })
        .await
        .map_err(|e| StoreError::Task(e.to_string()))?
    }

    /// Most recently opened first.
    pub async fn list_workspaces(&self) -> Result<Vec<Workspace>, StoreError> {
        self.with_conn(list_workspaces).await
    }

    /// Most recently updated first; `page` is zero-based; `origin` of `None` lists all.
    pub async fn list_sessions(
        &self,
        scope: Option<WorkspaceId>,
        origin: Option<SessionOrigin>,
        page: u32,
        page_size: u32,
    ) -> Result<Page<SessionCard>, StoreError> {
        self.with_conn(move |c| list_sessions(c, scope, origin, page, page_size))
            .await
    }

    /// Model, effort and Auto mode of the most recently updated standalone session `provider`
    /// has in Xade Code, or the model and effort of a later solo pick; another provider's model id is never returned.
    pub async fn last_model_choice(
        &self,
        provider: ProviderId,
    ) -> Result<Option<(String, Effort, bool)>, StoreError> {
        self.with_conn(move |c| {
            Ok(c.query_row(
                "WITH last AS (
                    SELECT model_id, effort, auto_mode, updated_at FROM sessions
                    WHERE origin = 'xade' AND multi_session_id IS NULL AND provider_id = ?1
                    ORDER BY updated_at DESC LIMIT 1)
                 SELECT model_id, effort, auto_mode, updated_at FROM last
                 UNION ALL
                 SELECT model_id, effort, COALESCE((SELECT auto_mode FROM last), 0), updated_at
                    FROM solo_picks WHERE provider_id = ?1
                 ORDER BY updated_at DESC LIMIT 1",
                [schema::provider_str(provider)],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        schema::parse_effort(1, &r.get::<_, String>(1)?)?,
                        r.get::<_, bool>(2)?,
                    ))
                },
            )
            .optional()?)
        })
        .await
    }

    /// Provider of the most recently updated standalone session created in Xade Code, else of the
    /// latest one imported from a CLI.
    pub async fn last_provider(&self) -> Result<Option<ProviderId>, StoreError> {
        self.with_conn(|c| {
            let latest = |origin: &str| {
                c.query_row(
                    &format!(
                        "SELECT provider_id FROM sessions
                         WHERE {origin} multi_session_id IS NULL
                         ORDER BY updated_at DESC LIMIT 1"
                    ),
                    [],
                    |r| schema::parse_provider(0, &r.get::<_, String>(0)?),
                )
                .optional()
            };
            Ok(match latest("origin = 'xade' AND")? {
                Some(provider) => Some(provider),
                None => latest("")?,
            })
        })
        .await
    }

    /// The provider last picked for solo sessions (`WriteOp::SaveSoloPick`).
    pub async fn solo_pick(&self) -> Result<Option<ProviderId>, StoreError> {
        self.with_conn(|c| {
            Ok(c.query_row(
                "SELECT provider_id FROM solo_picks ORDER BY updated_at DESC LIMIT 1",
                [],
                |r| schema::parse_provider(0, &r.get::<_, String>(0)?),
            )
            .optional()?)
        })
        .await
    }

    /// The saved team each workspace's latest team session started from, latest workspace first.
    /// A team deleted since is still listed.
    pub async fn last_teams(&self) -> Result<Vec<(WorkspaceId, TeamId)>, StoreError> {
        self.with_conn(|c| {
            let mut stmt = c.prepare(
                "SELECT workspace_id, team_id, MAX(updated_at) AS used FROM multi_sessions
                 WHERE team_id IS NOT NULL GROUP BY workspace_id ORDER BY used DESC",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    schema::parse_uuid(0, &r.get::<_, String>(0)?)?,
                    r.get::<_, String>(1)?,
                ))
            })?;
            let mut teams = Vec::new();
            for row in rows {
                let (workspace, team) = row?;
                if let Ok(team) = team.parse() {
                    teams.push((WorkspaceId(workspace), team));
                }
            }
            Ok(teams)
        })
        .await
    }

    /// Last saved quota windows (at most one per kind), possibly stale: check `resets_at`.
    pub async fn load_quota(&self) -> Result<Vec<QuotaWindow>, StoreError> {
        self.with_conn(load_quota).await
    }

    /// `provider_session_id` -> stored session, for deciding what an import must skip.
    pub async fn import_index(
        &self,
        provider: ProviderId,
    ) -> Result<HashMap<String, ImportRef>, StoreError> {
        self.with_conn(move |c| import_index(c, provider)).await
    }

    pub async fn load_session(&self, id: SessionId) -> Result<(Session, Vec<Message>), StoreError> {
        self.with_conn(move |c| load_session(c, id)).await
    }

    /// Every stored session that has a worktree folder, open or archived.
    pub async fn worktree_sessions(&self) -> Result<Vec<Session>, StoreError> {
        self.with_conn(|c| {
            let mut stmt = c.prepare(&format!(
                "SELECT {SESSION_COLS} FROM sessions WHERE worktree_path IS NOT NULL"
            ))?;
            let rows = stmt.query_map([], session_from_row)?;
            let sessions = rows.collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(sessions)
        })
        .await
    }

    pub async fn load_multi_session(
        &self,
        id: MultiSessionId,
    ) -> Result<LoadedMultiSession, StoreError> {
        self.with_conn(move |c| load_multi_session(c, id)).await
    }

    /// Every workspace, session, message, multi-session and Team feed entry, for a backup file.
    /// Quota windows are not included: they are live state, not history.
    pub async fn export_backup(&self) -> Result<StoreBackup, StoreError> {
        self.with_conn(export_backup).await
    }

    /// Highest `seq` in the multi-session's Team feed, or 0 when empty.
    pub async fn max_team_seq(&self, id: MultiSessionId) -> Result<i64, StoreError> {
        self.with_conn(move |c| {
            Ok(c.query_row(
                "SELECT COALESCE(MAX(seq), 0) FROM team_messages WHERE multi_session_id = ?1",
                [id.0.to_string()],
                |r| r.get(0),
            )?)
        })
        .await
    }

    /// Highest `seq` in the session, or 0 when it has no messages.
    pub async fn max_seq(&self, session_id: SessionId) -> Result<i64, StoreError> {
        self.with_conn(move |c| {
            Ok(c.query_row(
                "SELECT COALESCE(MAX(seq), 0) FROM messages WHERE session_id = ?1",
                [session_id.0.to_string()],
                |r| r.get(0),
            )?)
        })
        .await
    }

    /// The session's conversations in other providers and its pending hand-off.
    pub async fn conversations(&self, id: SessionId) -> Result<Conversations, StoreError> {
        self.with_conn(move |c| {
            let key = id.0.to_string();
            let handoff_after = c
                .query_row(
                    "SELECT handoff_after_seq FROM sessions WHERE id = ?1",
                    [&key],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            Ok(Conversations {
                handoff_after,
                parked: parked(c, Some(&key))?,
            })
        })
        .await
    }

    /// Local check reruns stored for a session, oldest first.
    pub async fn check_runs(
        &self,
        session_id: SessionId,
    ) -> Result<Vec<LocalCheckRun>, StoreError> {
        self.with_conn(move |c| {
            let mut stmt = c.prepare(
                "SELECT id, session_id, command, exit_code, output, started_at, ended_at,
                        tree_print, output_cut, branch
                 FROM check_runs WHERE session_id = ?1 ORDER BY started_at ASC",
            )?;
            let rows = stmt.query_map([session_id.0.to_string()], |r| {
                Ok(LocalCheckRun {
                    id: r.get(0)?,
                    session_id: schema::session_id(1, &r.get::<_, String>(1)?)?,
                    command: r.get(2)?,
                    exit_code: r.get(3)?,
                    output: r.get(4)?,
                    started_at: schema::parse_ts(5, &r.get::<_, String>(5)?)?,
                    ended_at: schema::parse_ts(6, &r.get::<_, String>(6)?)?,
                    tree_print: r.get(7)?,
                    output_cut: r.get(8)?,
                    branch: r.get(9)?,
                })
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
        .await
    }

    /// Automatic complementary check runs stored for a session, oldest first.
    pub async fn turn_checks(
        &self,
        session_id: SessionId,
    ) -> Result<Vec<TurnCheckRun>, StoreError> {
        self.with_conn(move |c| {
            let mut stmt = c.prepare(
                "SELECT id, session_id, anchor_id, command, exit_code, output, started_at,
                        ended_at, tree_print, output_cut, branch
                 FROM turn_checks WHERE session_id = ?1 ORDER BY started_at ASC",
            )?;
            let rows = stmt.query_map([session_id.0.to_string()], turn_check_from_row)?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
        .await
    }

    /// Models of a session's completed Xade Code turns, oldest first.
    pub async fn turn_models(&self, session_id: SessionId) -> Result<Vec<TurnModel>, StoreError> {
        self.with_conn(move |c| {
            let mut stmt = c.prepare(
                "SELECT provider_id, model_id, created_at FROM turn_usage
                 WHERE session_id = ?1 AND estimated = 0 ORDER BY created_at ASC",
            )?;
            let rows = stmt.query_map([session_id.0.to_string()], |r| {
                Ok(TurnModel {
                    provider_id: schema::parse_provider(0, &r.get::<_, String>(0)?)?,
                    model_id: r.get(1)?,
                    created_at: schema::parse_ts(2, &r.get::<_, String>(2)?)?,
                })
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
        .await
    }

    pub async fn search(
        &self,
        scope: Option<WorkspaceId>,
        origin: Option<SessionOrigin>,
        query: String,
        page: u32,
        page_size: u32,
    ) -> Result<Page<SessionCard>, StoreError> {
        self.with_conn(move |c| search::search(c, scope, origin, &query, page, page_size))
            .await
    }
}

pub(crate) fn card_from_union_row(r: &Row) -> rusqlite::Result<SessionCard> {
    let kind: String = r.get(0)?;
    let target = if kind == "m" {
        CardTarget::Multi(schema::multi_session_id(1, &r.get::<_, String>(1)?)?)
    } else {
        CardTarget::Session(schema::session_id(1, &r.get::<_, String>(1)?)?)
    };
    Ok(SessionCard {
        target,
        workspace_id: schema::workspace_id(2, &r.get::<_, String>(2)?)?,
        title: r.get(3)?,
        preview_snippet: r.get(4)?,
        model_id: r.get(5)?,
        updated_at: schema::parse_ts(6, &r.get::<_, String>(6)?)?,
        origin: schema::parse_origin(7, &r.get::<_, String>(7)?)?,
        excerpt: None,
        provider_session_id: r.get(8)?,
        provider_id: schema::parse_provider(9, &r.get::<_, String>(9)?)?,
        members: Vec::new(),
        team_id: None,
        schedule_status: r
            .get::<_, Option<String>>(10)?
            .and_then(|s| ScheduleStatus::from_str(&s)),
        archived: r.get(11)?,
    })
}

pub(crate) fn hydrate_multi_members(
    conn: &Connection,
    cards: &mut [SessionCard],
) -> Result<(), StoreError> {
    let mut stmt = conn.prepare(
        "SELECT provider_id, agent_handle, model_id FROM sessions
         WHERE multi_session_id = ?1
         ORDER BY member_order, id",
    )?;
    let mut team_stmt = conn.prepare("SELECT team_id FROM multi_sessions WHERE id = ?1")?;
    for card in cards {
        let Some(mid) = card.multi_id() else {
            continue;
        };
        let mid_str = mid.0.to_string();
        let members: Vec<MultiMemberBadge> = stmt
            .query_map([&mid_str], |r| {
                Ok(MultiMemberBadge {
                    provider_id: schema::parse_provider(0, &r.get::<_, String>(0)?)?,
                    handle: r.get::<_, String>(1)?,
                    model_id: r.get(2)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        if let Some(first) = members.first() {
            card.provider_id = first.provider_id;
        }
        card.members = members;
        let raw_team: Option<String> = team_stmt
            .query_row([&mid_str], |r| r.get(0))
            .optional()?
            .flatten();
        card.team_id = raw_team.and_then(|s| s.parse().ok());
    }
    Ok(())
}

fn list_workspaces(conn: &Connection) -> Result<Vec<Workspace>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, root_path, display_name, last_opened_at, is_open
         FROM workspaces ORDER BY last_opened_at DESC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Workspace {
            id: schema::workspace_id(0, &r.get::<_, String>(0)?)?,
            root_path: PathBuf::from(r.get::<_, String>(1)?),
            display_name: r.get(2)?,
            last_opened_at: schema::parse_ts(3, &r.get::<_, String>(3)?)?,
            is_open: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub(crate) fn list_sessions(
    conn: &Connection,
    scope: Option<WorkspaceId>,
    origin: Option<SessionOrigin>,
    page: u32,
    page_size: u32,
) -> Result<Page<SessionCard>, StoreError> {
    let tx = conn.unchecked_transaction()?;
    let size = page_size.max(1);
    let scope = scope.map(|w| w.0.to_string());
    let origin = origin.map(schema::origin_str);
    let total: i64 = tx.query_row(
        "SELECT
            (SELECT COUNT(*) FROM sessions
              WHERE multi_session_id IS NULL
                AND archived = 0
                AND (?1 IS NULL OR workspace_id = ?1)
                AND (?2 IS NULL OR origin = ?2))
            +
            (SELECT COUNT(*) FROM multi_sessions
              WHERE archived = 0
                AND (?1 IS NULL OR workspace_id = ?1)
                AND (?2 IS NULL OR 'xade' = ?2))",
        params![scope, origin],
        |r| r.get(0),
    )?;
    let mut stmt = tx.prepare(
        "SELECT 's' AS row_kind, id, workspace_id, title, preview_snippet, model_id,
                updated_at, origin, provider_session_id, provider_id, schedule_status, archived
         FROM sessions
         WHERE multi_session_id IS NULL
           AND archived = 0
           AND (?1 IS NULL OR workspace_id = ?1)
           AND (?2 IS NULL OR origin = ?2)
         UNION ALL
         SELECT 'm' AS row_kind, id, workspace_id, title, preview_snippet, '' AS model_id,
                updated_at, 'xade' AS origin, NULL AS provider_session_id, 'claude' AS provider_id,
                NULL AS schedule_status, archived
         FROM multi_sessions
         WHERE archived = 0
           AND (?1 IS NULL OR workspace_id = ?1)
           AND (?2 IS NULL OR 'xade' = ?2)
         ORDER BY updated_at DESC, id
         LIMIT ?3 OFFSET ?4",
    )?;
    let offset = i64::from(page).saturating_mul(i64::from(size));
    let mut items: Vec<SessionCard> = stmt
        .query_map(
            params![scope, origin, i64::from(size), offset],
            card_from_union_row,
        )?
        .collect::<Result<_, _>>()?;
    hydrate_multi_members(&tx, &mut items)?;
    Ok(Page {
        items,
        total: to_u64(total),
        page,
        page_size: size,
    })
}

fn load_quota(conn: &Connection) -> Result<Vec<QuotaWindow>, StoreError> {
    let mut stmt =
        conn.prepare("SELECT kind, utilization_pct, resets_at FROM quota ORDER BY kind")?;
    let rows = stmt.query_map([], |r| {
        Ok(QuotaWindow {
            kind: schema::parse_quota_kind(0, &r.get::<_, String>(0)?)?,
            utilization_pct: r.get(1)?,
            resets_at: r
                .get::<_, Option<String>>(2)?
                .map(|s| schema::parse_ts(2, &s))
                .transpose()?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The parked conversations of one session, or of all.
fn parked(conn: &Connection, session: Option<&str>) -> Result<Vec<ParkedConversation>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT session_id, provider_id, provider_session_id, seen_seq, last_seq,
                instructed_session, checks_announced, reported_cost_usd, context_tokens_used,
                context_window_max, sent_model_id, sent_effort, replaced
         FROM parked_conversations WHERE ?1 IS NULL OR session_id = ?1
         ORDER BY session_id, provider_id, replaced DESC, rowid",
    )?;
    let rows = stmt.query_map([session], |r| {
        Ok(ParkedConversation {
            session_id: schema::session_id(0, &r.get::<_, String>(0)?)?,
            provider_id: schema::parse_provider(1, &r.get::<_, String>(1)?)?,
            provider_session_id: r.get(2)?,
            seen_seq: r.get(3)?,
            last_seq: r.get(4)?,
            instructed_session: r.get(5)?,
            checks_announced: r.get(6)?,
            reported_cost_usd: r.get(7)?,
            context_tokens_used: to_u64(r.get(8)?),
            context_window_max: to_u64(r.get(9)?),
            sent_model_id: r.get(10)?,
            sent_effort: schema::parse_effort(11, &r.get::<_, String>(11)?)?,
            replaced: r.get(12)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Parked conversations count as their session's own, so an import never copies them.
fn import_index(
    conn: &Connection,
    provider: ProviderId,
) -> Result<HashMap<String, ImportRef>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT provider_session_id, id, origin, updated_at FROM sessions
         WHERE provider_id = ?1 AND provider_session_id IS NOT NULL
         UNION ALL
         SELECT p.provider_session_id, s.id, s.origin, s.updated_at
         FROM parked_conversations p JOIN sessions s ON s.id = p.session_id
         WHERE p.provider_id = ?1",
    )?;
    let rows = stmt.query_map([schema::provider_str(provider)], |r| {
        Ok((
            r.get::<_, String>(0)?,
            ImportRef {
                id: schema::session_id(1, &r.get::<_, String>(1)?)?,
                origin: schema::parse_origin(2, &r.get::<_, String>(2)?)?,
                updated_at: schema::parse_ts(3, &r.get::<_, String>(3)?)?,
            },
        ))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

const SESSION_COLS: &str = "id, workspace_id, provider_id, provider_session_id, title,
    preview_snippet, model_id, effort, auto_mode, context_tokens_used, context_window_max,
    input_tokens, output_tokens, cache_read_tokens, cost_usd, created_at, updated_at,
    origin, sent_model_id, sent_effort, multi_session_id, agent_handle, schedule_status,
    archived, checks_enabled, checks_announced, instructed_session, worktree_path,
    worktree_landed_at";

fn session_from_row(r: &Row) -> rusqlite::Result<Session> {
    Ok(Session {
        id: schema::session_id(0, &r.get::<_, String>(0)?)?,
        workspace_id: schema::workspace_id(1, &r.get::<_, String>(1)?)?,
        provider_id: schema::parse_provider(2, &r.get::<_, String>(2)?)?,
        provider_session_id: r.get(3)?,
        origin: schema::parse_origin(17, &r.get::<_, String>(17)?)?,
        title: r.get(4)?,
        preview_snippet: r.get(5)?,
        model_id: r.get(6)?,
        effort: schema::parse_effort(7, &r.get::<_, String>(7)?)?,
        sent_model_id: r.get(18)?,
        sent_effort: schema::parse_effort(19, &r.get::<_, String>(19)?)?,
        auto_mode: r.get(8)?,
        usage: UsageTotals {
            context_tokens_used: to_u64(r.get(9)?),
            context_window_max: to_u64(r.get(10)?),
            input_tokens: to_u64(r.get(11)?),
            output_tokens: to_u64(r.get(12)?),
            cache_read_tokens: to_u64(r.get(13)?),
            cost_usd: r.get(14)?,
        },
        created_at: schema::parse_ts(15, &r.get::<_, String>(15)?)?,
        updated_at: schema::parse_ts(16, &r.get::<_, String>(16)?)?,
        multi_session_id: r
            .get::<_, Option<String>>(20)?
            .map(|id| schema::multi_session_id(20, &id))
            .transpose()?,
        agent_handle: r.get(21)?,
        // An unknown value (written by a newer version) reads as none, never as a failure.
        schedule_status: r
            .get::<_, Option<String>>(22)?
            .and_then(|s| ScheduleStatus::from_str(&s)),
        archived: r.get(23)?,
        checks_enabled: r.get(24)?,
        checks_announced: r.get(25)?,
        instructed_session: r.get(26)?,
        worktree_path: r.get::<_, Option<String>>(27)?.map(PathBuf::from),
        worktree_landed_at: r
            .get::<_, Option<String>>(28)?
            .map(|ts| schema::parse_ts(28, &ts))
            .transpose()?,
    })
}

const MESSAGE_COLS: &str = "id, session_id, seq, role, content_text, thinking_text, tool_name,
    tool_use_id, tool_payload_json, is_error, created_at, provider_id, sender_handle, starts_turn";

fn message_from_row(r: &Row) -> rusqlite::Result<Message> {
    Ok(Message {
        id: schema::parse_uuid(0, &r.get::<_, String>(0)?)?,
        session_id: schema::session_id(1, &r.get::<_, String>(1)?)?,
        seq: r.get(2)?,
        role: schema::parse_role(3, &r.get::<_, String>(3)?)?,
        content_text: r.get(4)?,
        thinking_text: r.get(5)?,
        tool_name: r.get(6)?,
        tool_use_id: r.get(7)?,
        tool_payload_json: r.get(8)?,
        is_error: r.get(9)?,
        created_at: schema::parse_ts(10, &r.get::<_, String>(10)?)?,
        provider_id: r
            .get::<_, Option<String>>(11)?
            .map(|p| schema::parse_provider(11, &p))
            .transpose()?,
        sender_handle: r.get(12)?,
        starts_turn: r.get(13)?,
    })
}

fn turn_check_from_row(r: &Row) -> rusqlite::Result<TurnCheckRun> {
    Ok(TurnCheckRun {
        id: r.get(0)?,
        session_id: schema::session_id(1, &r.get::<_, String>(1)?)?,
        anchor_id: schema::parse_uuid(2, &r.get::<_, String>(2)?)?,
        command: r.get(3)?,
        exit_code: r.get(4)?,
        output: r.get(5)?,
        started_at: schema::parse_ts(6, &r.get::<_, String>(6)?)?,
        ended_at: schema::parse_ts(7, &r.get::<_, String>(7)?)?,
        tree_print: r.get(8)?,
        output_cut: r.get(9)?,
        branch: r.get(10)?,
    })
}

fn load_messages(conn: &Connection, session_key: &str) -> Result<Vec<Message>, StoreError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {MESSAGE_COLS} FROM messages WHERE session_id = ?1 ORDER BY seq"
    ))?;
    let messages = stmt
        .query_map([session_key], message_from_row)?
        .collect::<Result<_, _>>()?;
    Ok(messages)
}

fn load_session(conn: &Connection, id: SessionId) -> Result<(Session, Vec<Message>), StoreError> {
    let key = id.0.to_string();
    let session = conn
        .query_row(
            &format!("SELECT {SESSION_COLS} FROM sessions WHERE id = ?1"),
            [&key],
            session_from_row,
        )
        .optional()?
        .ok_or(StoreError::NotFound)?;
    let messages = load_messages(conn, &key)?;
    Ok((session, messages))
}

const MULTI_COLS: &str = "id, workspace_id, title, preview_snippet, created_at, updated_at, \
    team_id, archived, roles, style, instructions";

fn multi_from_row(r: &Row) -> rusqlite::Result<MultiSession> {
    Ok(MultiSession {
        id: schema::multi_session_id(0, &r.get::<_, String>(0)?)?,
        workspace_id: schema::workspace_id(1, &r.get::<_, String>(1)?)?,
        title: r.get(2)?,
        preview_snippet: r.get(3)?,
        created_at: schema::parse_ts(4, &r.get::<_, String>(4)?)?,
        updated_at: schema::parse_ts(5, &r.get::<_, String>(5)?)?,
        // An unreadable id is no team, like one deleted since.
        team_id: r.get::<_, Option<String>>(6)?.and_then(|t| t.parse().ok()),
        archived: r.get(7)?,
        // Unreadable roles read as none, like an unreadable team id.
        roles: r
            .get::<_, Option<String>>(8)?
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default(),
        // An unknown style reads as none.
        style: r
            .get::<_, Option<String>>(9)?
            .as_deref()
            .and_then(TeamStyle::from_key),
        inline_instructions: r.get(10)?,
    })
}

const TEAM_MESSAGE_COLS: &str = "id, multi_session_id, seq, kind, target_handle, sender_handle,
    sender_provider, content_text, created_at, delivery, targets, requested";

fn team_message_from_row(r: &Row) -> rusqlite::Result<TeamMessage> {
    let kind_str: String = r.get(3)?;
    let kind = match kind_str.as_str() {
        "user" => TeamMessageKind::User {
            target: r.get(4)?,
            delivery: r
                .get::<_, Option<String>>(9)?
                .and_then(|tag| Delivery::from_tag(&tag)),
        },
        "broadcast" => TeamMessageKind::Broadcast {
            sender_handle: r.get::<_, String>(5)?,
            sender_provider: schema::parse_provider(6, &r.get::<_, String>(6)?)?,
            delivery: r
                .get::<_, Option<String>>(9)?
                .and_then(|tag| Delivery::from_tag(&tag)),
            targets: r
                .get::<_, Option<String>>(10)?
                .map(|t| {
                    t.split(',')
                        .filter(|h| !h.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default(),
            requested: r
                .get::<_, Option<String>>(11)?
                .map(|t| {
                    t.split(',')
                        .filter(|h| !h.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default(),
        },
        other => return Err(schema::unknown_value(3, other.to_string())),
    };
    Ok(TeamMessage {
        id: schema::parse_uuid(0, &r.get::<_, String>(0)?)?,
        multi_session_id: schema::multi_session_id(1, &r.get::<_, String>(1)?)?,
        seq: r.get(2)?,
        kind,
        content_text: r.get(7)?,
        created_at: schema::parse_ts(8, &r.get::<_, String>(8)?)?,
    })
}

/// Every conversation row, read in one transaction, for a backup file.
fn export_backup(conn: &Connection) -> Result<StoreBackup, StoreError> {
    let tx = conn.unchecked_transaction()?;
    let workspaces = list_workspaces(&tx)?;
    let multi_sessions = tx
        .prepare(&format!(
            "SELECT {MULTI_COLS} FROM multi_sessions ORDER BY created_at, id"
        ))?
        .query_map([], multi_from_row)?
        .collect::<Result<_, _>>()?;
    // Standalone sessions first; members keep their roster order, which import re-derives.
    let sessions = tx
        .prepare(&format!(
            "SELECT {SESSION_COLS} FROM sessions
             ORDER BY multi_session_id IS NOT NULL, multi_session_id, member_order, created_at, id"
        ))?
        .query_map([], session_from_row)?
        .collect::<Result<_, _>>()?;
    let messages = tx
        .prepare(&format!(
            "SELECT {MESSAGE_COLS} FROM messages ORDER BY session_id, seq"
        ))?
        .query_map([], message_from_row)?
        .collect::<Result<_, _>>()?;
    let team_messages = tx
        .prepare(&format!(
            "SELECT {TEAM_MESSAGE_COLS} FROM team_messages ORDER BY multi_session_id, seq"
        ))?
        .query_map([], team_message_from_row)?
        .collect::<Result<_, _>>()?;
    let handoffs = tx
        .prepare("SELECT id, handoff_after_seq FROM sessions WHERE handoff_after_seq IS NOT NULL")?
        .query_map([], |r| {
            Ok((schema::session_id(0, &r.get::<_, String>(0)?)?, r.get(1)?))
        })?
        .collect::<Result<_, _>>()?;
    let turn_checks = tx
        .prepare(
            "SELECT id, session_id, anchor_id, command, exit_code, output, started_at,
                    ended_at, tree_print, output_cut, branch
             FROM turn_checks ORDER BY session_id, started_at",
        )?
        .query_map([], turn_check_from_row)?
        .collect::<Result<_, _>>()?;
    Ok(StoreBackup {
        workspaces,
        sessions,
        messages,
        multi_sessions,
        team_messages,
        parked: parked(&tx, None)?,
        handoffs,
        turn_checks,
    })
}

fn load_multi_session(
    conn: &Connection,
    id: MultiSessionId,
) -> Result<LoadedMultiSession, StoreError> {
    let tx = conn.unchecked_transaction()?;
    let key = id.0.to_string();
    let multi = tx
        .query_row(
            &format!("SELECT {MULTI_COLS} FROM multi_sessions WHERE id = ?1"),
            [&key],
            multi_from_row,
        )
        .optional()?
        .ok_or(StoreError::NotFound)?;

    let mut member_stmt = tx.prepare(&format!(
        "SELECT {SESSION_COLS} FROM sessions
         WHERE multi_session_id = ?1
         ORDER BY member_order, id"
    ))?;
    let member_rows: Vec<Session> = member_stmt
        .query_map([&key], session_from_row)?
        .collect::<Result<_, _>>()?;
    let mut members = Vec::with_capacity(member_rows.len());
    for session in member_rows {
        let messages = load_messages(&tx, &session.id.0.to_string())?;
        members.push((session, messages));
    }

    let mut team_stmt = tx.prepare(&format!(
        "SELECT {TEAM_MESSAGE_COLS} FROM team_messages WHERE multi_session_id = ?1 ORDER BY seq"
    ))?;
    let team_messages = team_stmt
        .query_map([&key], team_message_from_row)?
        .collect::<Result<_, _>>()?;

    Ok(LoadedMultiSession {
        multi,
        members,
        team_messages,
    })
}
