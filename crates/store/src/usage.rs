//! What the Usage window charts: sessions created in Xade Code only, grouped by local day so any filter is applied in memory.

use rusqlite::Connection;
use xade_core::{ProviderId, WorkspaceId};

use crate::schema::{self, to_u64};
use crate::StoreError;

/// Turns of one day, provider, workspace and model. Days count from 1970-01-01, in local time.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnRow {
    pub day: i64,
    pub provider: ProviderId,
    pub workspace: WorkspaceId,
    pub model: String,
    pub turns: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cost_usd: f64,
    /// How many of `turns` have a known cost.
    pub costed_turns: u64,
    /// Spread from a session's totals by the migration, not recorded turn by turn.
    pub estimated: bool,
}

/// Messages of one local day and hour, provider and workspace, in sessions created in Xade Code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityRow {
    pub day: i64,
    pub hour: u8,
    pub provider: ProviderId,
    pub workspace: WorkspaceId,
    pub prompts: u64,
    pub tool_calls: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsageReport {
    pub turns: Vec<TurnRow>,
    pub activity: Vec<ActivityRow>,
    /// Display name per workspace still stored.
    pub workspaces: Vec<(WorkspaceId, String)>,
}

/// Local day number of a `created_at` column.
macro_rules! day {
    ($col:literal) => {
        concat!(
            "CAST(julianday(date(",
            $col,
            ", 'localtime')) - 2440587.5 AS INTEGER)"
        )
    };
}

/// Everything from the last `days` days.
pub(crate) fn usage(conn: &Connection, days: u32) -> Result<UsageReport, StoreError> {
    let since = format!("-{days} days");
    let turns = conn
        .prepare(concat!(
            "SELECT ",
            day!("created_at"),
            ", provider_id, workspace_id, model_id, estimated,
                SUM(NOT estimated), SUM(input_tokens), SUM(output_tokens), SUM(cache_read_tokens),
                COALESCE(SUM(cost_usd), 0), COUNT(cost_usd)
             FROM turn_usage WHERE created_at >= strftime('%Y-%m-%d', 'now', ?1)
             GROUP BY 1, 2, 3, 4, 5"
        ))?
        .query_map([&since], |r| {
            Ok(TurnRow {
                day: r.get(0)?,
                provider: schema::parse_provider(1, &r.get::<_, String>(1)?)?,
                workspace: schema::workspace_id(2, &r.get::<_, String>(2)?)?,
                model: r.get(3)?,
                estimated: r.get(4)?,
                turns: to_u64(r.get(5)?),
                input_tokens: to_u64(r.get(6)?),
                output_tokens: to_u64(r.get(7)?),
                cache_read_tokens: to_u64(r.get(8)?),
                cost_usd: r.get(9)?,
                costed_turns: to_u64(r.get(10)?),
            })
        })?
        .collect::<Result<_, _>>()?;
    // A fork's copied messages are older than its session; they were counted in the original.
    // After a provider switch the earlier messages name the provider they were written with.
    let activity = conn
        .prepare(concat!(
            "SELECT ",
            day!("m.created_at"),
            ", CAST(strftime('%H', m.created_at, 'localtime') AS INTEGER),
                COALESCE(m.provider_id, s.provider_id), s.workspace_id,
                SUM(m.role = 'user' AND m.sender_handle IS NULL), SUM(m.role = 'tool_call')
             FROM messages m JOIN sessions s ON s.id = m.session_id
             WHERE s.origin = 'xade' AND m.role IN ('user', 'tool_call')
               AND m.created_at >= s.created_at
               AND m.created_at >= strftime('%Y-%m-%d', 'now', ?1)
             GROUP BY 1, 2, 3, 4"
        ))?
        .query_map([&since], |r| {
            Ok(ActivityRow {
                day: r.get(0)?,
                hour: r.get(1)?,
                provider: schema::parse_provider(2, &r.get::<_, String>(2)?)?,
                workspace: schema::workspace_id(3, &r.get::<_, String>(3)?)?,
                prompts: to_u64(r.get(4)?),
                tool_calls: to_u64(r.get(5)?),
            })
        })?
        .collect::<Result<_, _>>()?;
    let workspaces = conn
        .prepare("SELECT id, display_name FROM workspaces")?
        .query_map([], |r| {
            Ok((schema::workspace_id(0, &r.get::<_, String>(0)?)?, r.get(1)?))
        })?
        .collect::<Result<_, _>>()?;
    Ok(UsageReport {
        turns,
        activity,
        workspaces,
    })
}
