//! usage — usage and rate limits (O11). Maps values sent by agents into UI-independent types.
//!
//! **mycoder does not query usage limits itself** (it does not touch credentials or call private APIs).
//! Only values that agents proactively send over ACP arrive here:
//!
//! - **Claude** (claude-agent-acp 0.81.1): when Claude Code emits `rate_limit_event`, the adapter
//!   puts the SDK's `SDKRateLimitInfo` as-is into `_meta["_claude/rateLimit"]` of `usage_update`
//!   (`dist/acp-agent.js` 4620-4632). The shape is from SDK 0.3.280's `sdk.d.ts` (5423-5447):
//!   `status` (`allowed` / `allowed_warning` / `rejected`), `resetsAt` (unix seconds), `rateLimitType`
//!   (`five_hour` / `seven_day` / `seven_day_opus`, …), and `utilization` (**a ratio from 0 to 1**. Claude Code itself
//!   rounds header values into 0–1). `unifiedWindows`, which is not in the public type (all windows: 5-hour, weekly, and weekly with extra quota),
//!   `{utilization, resetsAt}` for each, is also carried there. Claude Code re-emits this whenever the integer percentage of a window's
//!   usage changes.
//! - **End of turn**: `PromptResponse._meta.quota` (claude-agent-acp 6862-6897 / codex-acp 1.13.1's
//!   `buildQuotaMeta`). `token_count` and per-model `model_usage[].token_count` (camelCase counters).
//! - **Codex**: no rate limits over ACP (only the prose from `/status`). Read the result of `codex app-server`'s
//!   `account/rateLimits/read` with [`rate_limits_from_codex`] (see [`crate::codex_limits`]).

use serde_json::Value;

/// A rate-limit window (which period the limit covers).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LimitWindow {
    /// The 5-hour window (Claude `five_hour` / Codex's 300-minute window).
    FiveHour,
    /// The weekly window (Claude `seven_day` / Codex's 10080-minute window).
    Weekly,
    /// A named window such as a per-model weekly window or an extra usage window (spelled exactly as Claude's `rateLimitType`).
    Named(String),
    /// A window with a length other than 5 hours or a week (Codex's `windowDurationMins`, in minutes).
    Minutes(u64),
}

impl LimitWindow {
    /// From Claude's `rateLimitType` (the keys of `unifiedWindows` use the same spelling).
    pub fn from_claude(kind: &str) -> LimitWindow {
        match kind {
            "five_hour" => LimitWindow::FiveHour,
            "seven_day" => LimitWindow::Weekly,
            other => LimitWindow::Named(other.to_string()),
        }
    }

    /// From a window length in minutes (Codex). 300 minutes = 5-hour window, 10080 minutes = weekly window.
    pub fn from_minutes(minutes: u64) -> LimitWindow {
        match minutes {
            300 => LimitWindow::FiveHour,
            10_080 => LimitWindow::Weekly,
            other => LimitWindow::Minutes(other),
        }
    }
}

/// Overall status (Claude's `status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitStatus {
    /// Allowed.
    Allowed,
    /// Allowed but near the limit (Claude issued a warning).
    Warning,
    /// Blocked because the limit was reached.
    Rejected,
}

/// The values for one window.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowUsage {
    pub window: LimitWindow,
    /// Percentage used (0–100). `None` if the agent did not report it.
    pub used_percent: Option<f64>,
    /// When the window resets (unix seconds).
    pub resets_at: Option<i64>,
}

/// Rate limits reported by an agent (one notification).
///
/// A notification does not necessarily include every window (Claude may send only a representative window), so
/// the receiver must replace values **per window**.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RateLimits {
    /// Overall status. Absent from Codex's app-server (`None`).
    pub status: Option<LimitStatus>,
    /// The windows received (only one entry per window).
    pub windows: Vec<WindowUsage>,
}

/// Tokens used in one turn (`PromptResponse._meta.quota`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TurnTokens {
    /// Input (excluding cache reads and writes).
    pub input: u64,
    pub output: u64,
    /// Input read from cache.
    pub cached_read: u64,
    /// Input written to cache (only Claude counts this).
    pub cached_write: u64,
    /// Total (the value reported by the agent, or the sum of the breakdown if absent).
    pub total: u64,
}

impl TurnTokens {
    fn add(self, other: TurnTokens) -> TurnTokens {
        TurnTokens {
            input: self.input.saturating_add(other.input),
            output: self.output.saturating_add(other.output),
            cached_read: self.cached_read.saturating_add(other.cached_read),
            cached_write: self.cached_write.saturating_add(other.cached_write),
            total: self.total.saturating_add(other.total),
        }
    }
}

/// Read `_meta["_claude/rateLimit"]` (the SDK's `SDKRateLimitInfo`). `None` if there is neither status nor windows.
///
/// For windows, read `unifiedWindows` (all windows) first, then overlay the representative window
/// (`rateLimitType` + `utilization` + `resetsAt`). While `status` is `allowed`, the representative window may not carry `utilization`, in which case
/// the value from `unifiedWindows` is kept. A `rejected` representative window with no utilization has hit its limit, so treat it as 100%.
pub fn rate_limits_from_claude(info: &Value) -> Option<RateLimits> {
    let object = info.as_object()?;
    let status = match object.get("status").and_then(Value::as_str) {
        Some("allowed") => Some(LimitStatus::Allowed),
        Some("allowed_warning") => Some(LimitStatus::Warning),
        Some("rejected") => Some(LimitStatus::Rejected),
        _ => None,
    };
    let mut windows: Vec<WindowUsage> = Vec::new();
    if let Some(unified) = object.get("unifiedWindows").and_then(Value::as_object) {
        for (kind, reading) in unified {
            let used_percent = reading
                .get("utilization")
                .and_then(Value::as_f64)
                .and_then(percent_from_utilization);
            let resets_at = reading.get("resetsAt").and_then(unix_seconds);
            if used_percent.is_none() && resets_at.is_none() {
                continue;
            }
            merge_window(
                &mut windows,
                WindowUsage {
                    window: LimitWindow::from_claude(kind),
                    used_percent,
                    resets_at,
                },
            );
        }
    }
    if let Some(kind) = object.get("rateLimitType").and_then(Value::as_str) {
        let mut used_percent = object
            .get("utilization")
            .and_then(Value::as_f64)
            .and_then(percent_from_utilization);
        if used_percent.is_none() && status == Some(LimitStatus::Rejected) {
            used_percent = Some(100.0);
        }
        let resets_at = object.get("resetsAt").and_then(unix_seconds);
        if used_percent.is_some() || resets_at.is_some() {
            merge_window(
                &mut windows,
                WindowUsage {
                    window: LimitWindow::from_claude(kind),
                    used_percent,
                    resets_at,
                },
            );
        }
    }
    if status.is_none() && windows.is_empty() {
        return None;
    }
    Some(RateLimits { status, windows })
}

/// Read the result of `codex app-server`'s `account/rateLimits/read` (`GetAccountRateLimitsResponse`).
///
/// Only the backward-compatible single-bucket `rateLimits` fields `primary` / `secondary` are used (shape verified with codex 0.144.6's
/// `generate-json-schema`: `usedPercent` is an integer 0–100, `resetsAt` is unix seconds, and
/// `windowDurationMins` is the window length). A window without a length cannot be classified, so keep it under the name `primary` / `secondary`.
pub fn rate_limits_from_codex(result: &Value) -> Option<RateLimits> {
    let snapshot = result.get("rateLimits")?.as_object()?;
    let mut windows = Vec::new();
    for key in ["primary", "secondary"] {
        let Some(reading) = snapshot.get(key).and_then(Value::as_object) else {
            continue;
        };
        let used_percent = reading
            .get("usedPercent")
            .and_then(Value::as_f64)
            .filter(|percent| percent.is_finite())
            .map(|percent| percent.clamp(0.0, 100.0));
        let resets_at = reading.get("resetsAt").and_then(unix_seconds);
        if used_percent.is_none() && resets_at.is_none() {
            continue;
        }
        let window = match reading.get("windowDurationMins").and_then(Value::as_u64) {
            Some(minutes) => LimitWindow::from_minutes(minutes),
            None => LimitWindow::Named(key.to_string()),
        };
        merge_window(
            &mut windows,
            WindowUsage {
                window,
                used_percent,
                resets_at,
            },
        );
    }
    if windows.is_empty() {
        return None;
    }
    Some(RateLimits {
        status: None,
        windows,
    })
}

/// Read this turn's tokens from `PromptResponse._meta`'s `quota`.
///
/// If per-model rows (`model_usage`) exist, sum them — in Claude, `token_count` counts only the main
/// loop, whereas `model_usage` is the billing value that includes subagents and compaction (see the adapter's
/// `turnQuotaMeta` comment). Without rows, use `token_count`. For Codex, both mean "the last request of the turn"
/// (`last` in `thread/tokenUsage/updated`), so turns that called the model multiple times report a lower count.
pub fn turn_tokens_from_quota(meta: &serde_json::Map<String, Value>) -> Option<TurnTokens> {
    let quota = meta.get("quota")?;
    let per_model = quota
        .get("model_usage")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| row.get("token_count"))
        .filter_map(token_count_from)
        .reduce(TurnTokens::add);
    per_model.or_else(|| quota.get("token_count").and_then(token_count_from))
}

/// A single `token_count` (`{totalTokens, inputTokens, cachedInputTokens, cachedWriteTokens?,
/// outputTokens, reasoningOutputTokens}`). If all are zero, treat it as "not used" and return `None`.
fn token_count_from(value: &Value) -> Option<TurnTokens> {
    let object = value.as_object()?;
    let count = |key: &str| object.get(key).and_then(token_count).unwrap_or(0);
    let mut tokens = TurnTokens {
        input: count("inputTokens"),
        output: count("outputTokens"),
        cached_read: count("cachedInputTokens"),
        cached_write: count("cachedWriteTokens"),
        total: count("totalTokens"),
    };
    if tokens.total == 0 {
        tokens.total = tokens
            .input
            .saturating_add(tokens.output)
            .saturating_add(tokens.cached_read)
            .saturating_add(tokens.cached_write);
    }
    (tokens.total > 0).then_some(tokens)
}

/// A single token count. Accepts integers or floats with integer values (JS numbers).
fn token_count(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| {
        value
            .as_f64()
            .filter(|count| count.is_finite() && *count >= 0.0)
            .map(|count| count.round() as u64)
    })
}

/// A single unix timestamp. Accepts integers or floats.
fn unix_seconds(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| {
        value
            .as_f64()
            .filter(|seconds| seconds.is_finite())
            .map(|seconds| seconds.round() as i64)
    })
}

/// Convert Claude's `utilization` (a 0–1 ratio) into a 0–100 percentage. Values above 1 are treated as already being percentages,
/// since Claude Code currently rounds to 0–1 but the same SDK's `/usage` API returns 0–100, so that a future
/// alignment does not produce 4200%.
fn percent_from_utilization(utilization: f64) -> Option<f64> {
    if !utilization.is_finite() || utilization < 0.0 {
        return None;
    }
    let percent = if utilization <= 1.0 {
        utilization * 100.0
    } else {
        utilization
    };
    Some(percent.min(100.0))
}

/// If the same window already exists, overwrite it only with the **known values** from the newer one (do not clear missing values).
fn merge_window(windows: &mut Vec<WindowUsage>, incoming: WindowUsage) {
    match windows
        .iter_mut()
        .find(|window| window.window == incoming.window)
    {
        Some(existing) => {
            if incoming.used_percent.is_some() {
                existing.used_percent = incoming.used_percent;
            }
            if incoming.resets_at.is_some() {
                existing.resets_at = incoming.resets_at;
            }
        }
        None => windows.push(incoming),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The actual shape of `_meta["_claude/rateLimit"]` built by claude-agent-acp from `rate_limit_event`
    /// (the SDK's `SDKRateLimitInfo` plus internal `unifiedWindows`, arranged by Claude Code's `Sa()`).
    #[test]
    fn claude_rate_limit_meta_becomes_windows() {
        let info = json!({
            "status": "allowed_warning",
            "resetsAt": 1_790_000_000,
            "rateLimitType": "five_hour",
            "utilization": 0.92,
            "isUsingOverage": false,
            "surpassedThreshold": 0.9,
            "unifiedWindows": {
                "five_hour": {"utilization": 0.91, "resetsAt": 1_790_000_000},
                "seven_day": {"utilization": 0.18, "resetsAt": 1_790_400_000},
                "seven_day_overage_included": {"utilization": 0.05, "resetsAt": 1_790_400_000}
            }
        });
        let limits = rate_limits_from_claude(&info).expect("windows can be read");
        assert_eq!(limits.status, Some(LimitStatus::Warning));
        let find = |window: LimitWindow| {
            limits
                .windows
                .iter()
                .find(|reading| reading.window == window)
                .cloned()
        };
        let five_hour = find(LimitWindow::FiveHour).expect("5-hour window");
        // The representative window (public field) overwrites the same window in unifiedWindows. 0–1 becomes a percentage.
        assert!((five_hour.used_percent.expect("usage percentage") - 92.0).abs() < 1e-9);
        assert_eq!(five_hour.resets_at, Some(1_790_000_000));
        let weekly = find(LimitWindow::Weekly).expect("weekly window");
        assert!((weekly.used_percent.expect("usage percentage") - 18.0).abs() < 1e-9);
        assert_eq!(weekly.resets_at, Some(1_790_400_000));
        assert!(find(LimitWindow::Named("seven_day_overage_included".into())).is_some());
        assert_eq!(
            limits.windows.len(),
            3,
            "only one entry per window: {limits:?}"
        );
    }

    /// While `status` is `allowed`, the representative window may have no utilization; keep the unifiedWindows value in that case,
    /// so it also works with the public type alone (older Claude Code without unifiedWindows).
    #[test]
    fn claude_rate_limit_keeps_known_values_and_works_without_unified_windows() {
        let info = json!({
            "status": "allowed",
            "resetsAt": 1_790_000_000,
            "rateLimitType": "five_hour",
            "unifiedWindows": {"five_hour": {"utilization": 0.42, "resetsAt": 1_790_000_000}}
        });
        let limits = rate_limits_from_claude(&info).expect("can read");
        assert_eq!(limits.status, Some(LimitStatus::Allowed));
        assert_eq!(limits.windows.len(), 1);
        assert!((limits.windows[0].used_percent.expect("usage percentage") - 42.0).abs() < 1e-9);

        let public_only = json!({
            "status": "allowed_warning",
            "resetsAt": 1_790_400_000,
            "rateLimitType": "seven_day_opus",
            "utilization": 0.8
        });
        let limits = rate_limits_from_claude(&public_only).expect("can read");
        assert_eq!(
            limits.windows,
            vec![WindowUsage {
                window: LimitWindow::Named("seven_day_opus".into()),
                used_percent: Some(80.0),
                resets_at: Some(1_790_400_000),
            }]
        );
    }

    /// A blocked (`rejected`) representative window is treated as 100% even without utilization. Do not discard status-only notifications
    /// (needed to clear a previous `rejected`). Values with a different shape are not read.
    #[test]
    fn claude_rejection_and_status_only_updates() {
        let rejected = json!({
            "status": "rejected",
            "resetsAt": 1_790_000_000,
            "rateLimitType": "five_hour",
            "isUsingOverage": false
        });
        let limits = rate_limits_from_claude(&rejected).expect("can read");
        assert_eq!(limits.status, Some(LimitStatus::Rejected));
        assert_eq!(limits.windows[0].used_percent, Some(100.0));

        let status_only = rate_limits_from_claude(&json!({"status": "allowed"})).expect("can read");
        assert_eq!(status_only.status, Some(LimitStatus::Allowed));
        assert!(status_only.windows.is_empty());

        assert_eq!(rate_limits_from_claude(&json!("five_hour")), None);
        assert_eq!(rate_limits_from_claude(&json!({"foo": 1})), None);
        // Discard negative or NaN-equivalent utilization. Treat values above 1 as percentages (do not produce 4200%).
        let odd = json!({
            "rateLimitType": "five_hour",
            "utilization": 42,
            "unifiedWindows": {"seven_day": {"utilization": -1, "resetsAt": 1_790_400_000}}
        });
        let limits = rate_limits_from_claude(&odd).expect("can read");
        let five_hour = limits
            .windows
            .iter()
            .find(|reading| reading.window == LimitWindow::FiveHour)
            .expect("5-hour window");
        assert_eq!(five_hour.used_percent, Some(42.0));
        let weekly = limits
            .windows
            .iter()
            .find(|reading| reading.window == LimitWindow::Weekly)
            .expect("weekly window (reset time only)");
        assert_eq!(weekly.used_percent, None);
    }

    /// Window classification: Claude uses the spelling of `rateLimitType`, Codex uses the window length (300 / 10080 minutes).
    #[test]
    fn windows_are_classified_by_name_or_length() {
        assert_eq!(LimitWindow::from_claude("five_hour"), LimitWindow::FiveHour);
        assert_eq!(LimitWindow::from_claude("seven_day"), LimitWindow::Weekly);
        assert_eq!(
            LimitWindow::from_claude("seven_day_sonnet"),
            LimitWindow::Named("seven_day_sonnet".into())
        );
        assert_eq!(
            LimitWindow::from_claude("overage"),
            LimitWindow::Named("overage".into())
        );
        assert_eq!(LimitWindow::from_minutes(300), LimitWindow::FiveHour);
        assert_eq!(LimitWindow::from_minutes(10_080), LimitWindow::Weekly);
        assert_eq!(LimitWindow::from_minutes(60), LimitWindow::Minutes(60));
    }

    /// The result of `codex app-server`'s `account/rateLimits/read` (in the shape of the generated schema).
    #[test]
    fn codex_rate_limits_response_becomes_windows() {
        let result = json!({
            "rateLimits": {
                "limitId": "codex",
                "limitName": null,
                "planType": "plus",
                "primary": {"usedPercent": 12, "windowDurationMins": 300, "resetsAt": 1_790_000_000},
                "secondary": {"usedPercent": 30, "windowDurationMins": 10080, "resetsAt": 1_790_400_000},
                "credits": {"hasCredits": false, "unlimited": false, "balance": null}
            },
            "rateLimitsByLimitId": null,
            "rateLimitResetCredits": null
        });
        let limits = rate_limits_from_codex(&result).expect("can read");
        assert_eq!(limits.status, None);
        assert_eq!(
            limits.windows,
            vec![
                WindowUsage {
                    window: LimitWindow::FiveHour,
                    used_percent: Some(12.0),
                    resets_at: Some(1_790_000_000),
                },
                WindowUsage {
                    window: LimitWindow::Weekly,
                    used_percent: Some(30.0),
                    resets_at: Some(1_790_400_000),
                },
            ]
        );
        // Do not guess the type of a window without a length. `None` if there are no windows.
        let unknown =
            json!({"rateLimits": {"primary": {"usedPercent": 5, "windowDurationMins": null}}});
        assert_eq!(
            rate_limits_from_codex(&unknown).expect("can read").windows[0].window,
            LimitWindow::Named("primary".into())
        );
        assert_eq!(
            rate_limits_from_codex(&json!({"rateLimits": {"primary": null, "secondary": null}})),
            None
        );
    }

    /// Claude's `_meta.quota`: sum the per-model rows (which include subagents).
    #[test]
    fn claude_quota_sums_model_usage_rows() {
        let meta = json!({
            "quota": {
                "token_count": {
                    "totalTokens": 1_500, "inputTokens": 100, "cachedInputTokens": 1_000,
                    "cachedWriteTokens": 200, "outputTokens": 200, "reasoningOutputTokens": 0
                },
                "model_usage": [
                    {"model": "claude-opus-5[1m]", "token_count": {
                        "totalTokens": 1_500, "inputTokens": 100, "cachedInputTokens": 1_000,
                        "cachedWriteTokens": 200, "outputTokens": 200, "reasoningOutputTokens": 0}},
                    {"model": "claude-haiku-4-5", "token_count": {
                        "totalTokens": 300, "inputTokens": 250, "cachedInputTokens": 0,
                        "cachedWriteTokens": 0, "outputTokens": 50, "reasoningOutputTokens": 0}}
                ]
            }
        });
        let meta = meta.as_object().expect("object").clone();
        assert_eq!(
            turn_tokens_from_quota(&meta),
            Some(TurnTokens {
                input: 350,
                output: 250,
                cached_read: 1_000,
                cached_write: 200,
                total: 1_800,
            })
        );
    }

    /// Codex's `_meta.quota` (no `cachedWriteTokens`). Without per-model rows, use `token_count`;
    /// `None` if nothing is present or all values are zero.
    #[test]
    fn codex_quota_and_missing_quota() {
        let meta = json!({
            "quota": {
                "token_count": {
                    "totalTokens": 5_000, "inputTokens": 1_000, "cachedInputTokens": 3_500,
                    "outputTokens": 500, "reasoningOutputTokens": 120
                },
                "model_usage": []
            }
        });
        let meta = meta.as_object().expect("object").clone();
        assert_eq!(
            turn_tokens_from_quota(&meta),
            Some(TurnTokens {
                input: 1_000,
                output: 500,
                cached_read: 3_500,
                cached_write: 0,
                total: 5_000,
            })
        );
        let empty = json!({"quota": {"token_count": null, "model_usage": []}});
        assert_eq!(
            turn_tokens_from_quota(empty.as_object().expect("object")),
            None
        );
        let zero = json!({"quota": {"token_count": {"totalTokens": 0, "inputTokens": 0}}});
        assert_eq!(
            turn_tokens_from_quota(zero.as_object().expect("object")),
            None
        );
        let unrelated = json!({"claudeCode": {"terminal": true}});
        assert_eq!(
            turn_tokens_from_quota(unrelated.as_object().expect("object")),
            None
        );
    }
}
