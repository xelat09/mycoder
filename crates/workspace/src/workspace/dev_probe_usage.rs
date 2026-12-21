//! The usage-ledger seeding dev probe (`MYCODER_USAGE_PROBE=seed`).

use super::*;

impl Workspace {
    /// Development: write 12 days of usage to the ledger (`MYCODER_USAGE_PROBE=seed`). To avoid dirtying the real DB,
    /// only write when isolated with `MYCODER_HOME`. Include turns with no report (verify R08's `—` / `≥`):
    /// today's last Claude turn has no tokens, two days ago the first Claude turn has no cost,
    /// and yesterday's Codex has no token reports at all.
    #[cfg(debug_assertions)]
    pub(crate) fn debug_seed_usage_rows(&self, cx: &mut Context<Self>) {
        if std::env::var_os("MYCODER_HOME").is_none() {
            eprintln!(
                "MYCODER_USAGE_PROBE=seed: no MYCODER_HOME, so not writing (protecting the real DB)"
            );
            return;
        }
        let Some(storage) = self.persistence.storage.clone() else {
            eprintln!("MYCODER_USAGE_PROBE=seed: no DB");
            return;
        };
        let mut records = Vec::new();
        let now = agent_panel::now_unix_ms();
        const HOUR: i64 = 3_600_000;
        for day in 0..12_i64 {
            let turns = [
                (
                    "Claude Code",
                    3 + day % 4,
                    38_000 + day * 5_300,
                    Some(0.42 + day as f64 * 0.11),
                ),
                ("Codex", (day % 3) + 1, 21_000 + (day % 5) * 9_000, None),
            ];
            for (agent, count, tokens, cost) in turns {
                if agent == "Codex" && day % 4 == 3 {
                    continue; // a day without Codex usage
                }
                for turn in 0..count {
                    let tokens_reported = !(day == 1 && agent == "Codex"
                        || day == 0 && agent == "Claude Code" && turn == count - 1);
                    let cost_reported = !(day == 2 && agent == "Claude Code" && turn == 0);
                    let record = storage::TurnUsageRecord {
                        thread_id: format!("probe-{agent}"),
                        agent: agent.to_string(),
                        ended_at: now - day * 24 * HOUR - turn * HOUR,
                        tokens: tokens_reported.then_some(storage::TurnTokenCounts {
                            input: tokens as u64 / 4,
                            output: tokens as u64 / 4,
                            cached_read: tokens as u64 / 2,
                            cached_write: 0,
                            total: tokens as u64,
                        }),
                        cost_usd: cost
                            .filter(|_| cost_reported)
                            .map(|cost| cost / count as f64),
                        session_cost_usd: None,
                    };
                    records.push(record);
                }
            }
        }
        cx.background_executor()
            .spawn(async move {
                for record in records {
                    if let Err(error) = storage.record_turn_usage(&record) {
                        eprintln!("MYCODER_USAGE_PROBE=seed: could not write: {error:#}");
                    }
                }
            })
            .detach();
    }
}
