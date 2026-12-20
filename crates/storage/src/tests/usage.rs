use super::temp_db;
use crate::schema::UsageRow;
use crate::*;
use redb::{ReadableDatabase as _, ReadableTable as _};

/// Per-turn usage (O11): aggregate by local date × agent. The day boundary is local midnight
/// (`offset_ms`); turns before `since_ms` are excluded, and a day with only cost-less turns has cost `None`.
/// Unreported tokens are written as NULL and not added as 0 to totals (the count of reporting turns is included, R08).
#[test]
fn turn_usage_is_aggregated_per_local_day_and_agent() {
    let path = temp_db("turn_usage");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).unwrap();
    const DAY: i64 = 86_400_000;
    const HOUR: i64 = 3_600_000;
    // UTC+9 (Japan). 2026-09-25 16:00 UTC is 2026-09-26 01:00 local.
    let offset = 9 * HOUR;
    let day_start_utc = 20_722 * DAY; // 2026-09-26 00:00 UTC
    let record =
        |thread: &str, agent: &str, ended_at: i64, total: Option<u64>, cost: Option<f64>| {
            TurnUsageRecord {
                thread_id: thread.into(),
                agent: agent.into(),
                ended_at,
                tokens: total.map(|total| TurnTokenCounts {
                    input: total / 2,
                    output: total / 2,
                    total,
                    ..TurnTokenCounts::default()
                }),
                cost_usd: cost,
                session_cost_usd: cost,
            }
        };
    for row in [
        // outside the aggregation range (too old)
        record(
            "t1",
            "Claude Code",
            day_start_utc - 40 * DAY,
            Some(9_999),
            Some(9.0),
        ),
        // local 2026-09-25
        record(
            "t1",
            "Claude Code",
            day_start_utc - 20 * HOUR,
            Some(500),
            None,
        ),
        // local 2026-09-26 (16:00 the previous day and 02:00/02:30 that day in UTC). The last turn
        // reports only cost, no tokens (not added as zero).
        record(
            "t1",
            "Claude Code",
            day_start_utc - 8 * HOUR,
            Some(1_000),
            Some(0.25),
        ),
        record(
            "t1",
            "Claude Code",
            day_start_utc + 2 * HOUR,
            Some(3_000),
            Some(0.5),
        ),
        record(
            "t1",
            "Claude Code",
            day_start_utc + 2 * HOUR + HOUR / 2,
            None,
            Some(0.75),
        ),
        record("t2", "Codex", day_start_utc + 3 * HOUR, Some(7_000), None),
        // A day with neither tokens nor cost reported (local 2026-09-24 17:00).
        record("t2", "Codex", day_start_utc - 40 * HOUR, None, None),
    ] {
        storage.record_turn_usage(&row).unwrap();
    }
    let rows = storage
        .daily_usage(day_start_utc - 30 * DAY, offset)
        .unwrap();
    let today = (day_start_utc + offset) / DAY;
    assert_eq!(
        rows,
        vec![
            DailyUsage {
                day: today,
                agent: "Claude Code".into(),
                turns: 3,
                total_tokens: Some(4_000),
                token_turns: 2,
                cost_usd: Some(1.5),
                cost_turns: 3,
            },
            DailyUsage {
                day: today,
                agent: "Codex".into(),
                turns: 1,
                total_tokens: Some(7_000),
                token_turns: 1,
                cost_usd: None,
                cost_turns: 0,
            },
            DailyUsage {
                day: today - 1,
                agent: "Claude Code".into(),
                turns: 1,
                total_tokens: Some(500),
                token_turns: 1,
                cost_usd: None,
                cost_turns: 0,
            },
            DailyUsage {
                day: today - 2,
                agent: "Codex".into(),
                turns: 1,
                total_tokens: None,
                token_turns: 0,
                cost_usd: None,
                cost_turns: 0,
            },
        ]
    );
    // Unreported tokens remain NULL, not 0 (including the breakdown column).
    let unreported = storage
        .run(move |db| {
            let txn = db.begin_read()?;
            let table = txn.open_table(TURN_USAGE)?;
            let mut count = 0i64;
            for row in table.iter()? {
                let (_, value) = row?;
                let usage: UsageRow = serde_json::from_str(value.value())?;
                if usage.total.is_none()
                    && usage.input.is_none()
                    && usage.output.is_none()
                    && usage.cached_read.is_none()
                    && usage.cached_write.is_none()
                {
                    count += 1;
                }
            }
            Ok(count)
        })
        .unwrap();
    assert_eq!(unreported, 2);
    // Baseline for cumulative conversation cost: the last known value for that thread (skip rows with no cost).
    assert_eq!(storage.last_session_cost("t1").unwrap(), Some(0.75));
    assert_eq!(storage.last_session_cost("t2").unwrap(), None);
    assert_eq!(storage.last_session_cost("none").unwrap(), None);
    let _ = std::fs::remove_file(&path);
}
