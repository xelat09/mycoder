//! Per-turn usage: the token/cost ledger, daily aggregation, and the session-cost baseline.

use anyhow::{Context as _, Result};
use redb::{ReadableDatabase as _, ReadableTable as _};

use crate::schema::{DailyUsage, TurnTokenCounts, TurnUsageRecord, UsageRow, META, TURN_USAGE};
use crate::util::{de, json, next_id};
use crate::worker::Storage;

impl Storage {
    // ── Per-turn usage (O11): used for Stats daily totals and for carrying the cost-delta baseline ──

    /// Append one row of usage for a turn (when it finishes). NULL if no tokens were reported.
    pub fn record_turn_usage(&self, record: &TurnUsageRecord) -> Result<()> {
        let record = record.clone();
        let count = |value: u64| i64::try_from(value).unwrap_or(i64::MAX);
        let tokens = record.tokens;
        let field =
            |pick: fn(&TurnTokenCounts) -> u64| tokens.as_ref().map(|tokens| count(pick(tokens)));
        let row = UsageRow {
            thread_id: record.thread_id,
            agent: record.agent,
            ended_at: record.ended_at,
            input: field(|tokens| tokens.input),
            output: field(|tokens| tokens.output),
            cached_read: field(|tokens| tokens.cached_read),
            cached_write: field(|tokens| tokens.cached_write),
            total: field(|tokens| tokens.total),
            cost_usd: record.cost_usd,
            session_cost_usd: record.session_cost_usd,
        };
        self.run(move |db| {
            let txn = db.begin_write().context("turn_usage write")?;
            {
                let mut table = txn.open_table(TURN_USAGE).context("turn_usage table")?;
                let mut meta = txn.open_table(META).context("meta table")?;
                let id = next_id(&mut meta, "next_usage_id")?;
                table
                    .insert(id, json(&row).as_str())
                    .context("failed to append turn_usage")?;
            }
            txn.commit().context("turn_usage commit")
        })
    }

    /// Last recorded cumulative conversation cost for this thread (USD). A conversation resumed with `session/load`
    /// includes past amounts in its first cumulative value, so use this as the delta baseline. `None` if no record exists.
    pub fn last_session_cost(&self, thread_id: &str) -> Result<Option<f64>> {
        let thread_id = thread_id.to_string();
        self.run(move |db| {
            let txn = db.begin_read().context("turn_usage read")?;
            let table = txn.open_table(TURN_USAGE).context("turn_usage table")?;
            for row in table.iter().context("failed to read turn_usage")?.rev() {
                let (_, value) = row.context("failed to get turn_usage row")?;
                let usage: UsageRow = de(value.value())?;
                if usage.thread_id == thread_id {
                    if let Some(cost) = usage.session_cost_usd {
                        return Ok(Some(cost));
                    }
                }
            }
            Ok(None)
        })
    }

    /// Aggregate turns since `since_ms` by local date × agent (newest day first, and within a day,
    /// ordered by agent name). `offset_ms` is the local offset from UTC (so the day boundary is local midnight).
    /// Turns with no report (NULL) are excluded from sums (not added as 0), and the count of reporting turns is included.
    pub fn daily_usage(&self, since_ms: i64, offset_ms: i64) -> Result<Vec<DailyUsage>> {
        self.run(move |db| {
            let txn = db.begin_read().context("turn_usage read")?;
            let table = txn.open_table(TURN_USAGE).context("turn_usage table")?;
            #[derive(Default)]
            struct Bucket {
                turns: i64,
                total_tokens: Option<i64>,
                token_turns: i64,
                cost_usd: Option<f64>,
                cost_turns: i64,
            }
            let mut buckets: std::collections::BTreeMap<(i64, String), Bucket> =
                std::collections::BTreeMap::new();
            for row in table.iter().context("failed to read daily usage")? {
                let (_, value) = row.context("failed to get daily usage row")?;
                let usage: UsageRow = de(value.value())?;
                if usage.ended_at < since_ms {
                    continue;
                }
                let day = (usage.ended_at + offset_ms) / 86_400_000;
                let bucket = buckets.entry((day, usage.agent)).or_default();
                bucket.turns += 1;
                if let Some(total) = usage.total {
                    *bucket.total_tokens.get_or_insert(0) += total;
                    bucket.token_turns += 1;
                }
                if let Some(cost) = usage.cost_usd {
                    *bucket.cost_usd.get_or_insert(0.0) += cost;
                    bucket.cost_turns += 1;
                }
            }
            // BTreeMap iterates (day, agent) ascending; the SQL ordered day DESC, agent ASC.
            let mut result: Vec<DailyUsage> = buckets
                .into_iter()
                .map(|((day, agent), bucket)| DailyUsage {
                    day,
                    agent,
                    turns: bucket.turns,
                    total_tokens: bucket.total_tokens,
                    token_turns: bucket.token_turns,
                    cost_usd: bucket.cost_usd,
                    cost_turns: bucket.cost_turns,
                })
                .collect();
            result.sort_by(|a, b| b.day.cmp(&a.day).then_with(|| a.agent.cmp(&b.agent)));
            Ok(result)
        })
    }
}
