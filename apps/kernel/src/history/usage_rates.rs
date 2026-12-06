//! Per-agent usage attribution and per-account burn-rate calculation (row 534).
use std::collections::BTreeMap;

use crate::account_profile::{
    ProviderAccountUsageMeter, ProviderAccountUsageMeterKind, ProviderAccountUsageSnapshot,
};
use crate::local::{
    AccountAgentUsageShare, AccountUsageSummary, AgentConsumptionSummary, UsageUnitKind,
};
use crate::provider::ModelTokenCounts;

/// Maximum number of top agents returned per account breakdown (row 536).
const MAX_ACCOUNT_TOP_AGENTS: usize = 8;

/// Trailing window used for burn rates (1 hour).
pub(crate) const RATE_WINDOW_SECS: u64 = 3_600;
const RATE_WINDOW_MS: u64 = RATE_WINDOW_SECS * 1_000;
/// Minimum elapsed span when extrapolating a rate from a brand-new run (1 minute),
/// preventing division by near-zero seconds right after the first turn.
const MIN_RATE_SPAN_MS: u64 = 60_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UsageTurnRecord {
    pub session_id: String,
    pub agent_id: String,
    pub provider: String,
    pub model: String,
    pub account_profile: Option<String>,
    pub recorded_at_ms: u64,
    pub tokens: ModelTokenCounts,
    pub cost_nanodollars: Option<u128>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AccountMeterSample {
    pub meter_id: String,
    pub observed_at_ms: u64,
    pub resets_at_ms: Option<u64>,
    pub window_duration_minutes: Option<u64>,
    pub used_percent: Option<f64>,
    pub used_amount: Option<f64>,
    pub unit: Option<String>,
}

impl UsageTurnRecord {
    pub(crate) fn total_tokens(&self) -> u64 {
        self.tokens
            .input_tokens
            .saturating_add(self.tokens.output_tokens)
    }

    fn fallback_weight(&self) -> u128 {
        // Weight output tokens higher than cached/input tokens when a model has no published unit rate.
        let uncached_input = self
            .tokens
            .input_tokens
            .saturating_sub(self.tokens.cached_input_tokens);
        u128::from(uncached_input)
            .saturating_add(u128::from(self.tokens.cached_input_tokens) / 5)
            .saturating_add(u128::from(self.tokens.output_tokens).saturating_mul(4))
            .max(1)
    }
}

/// Picks the primary non-retired rolling-limit meter (shortest active window, e.g. 5h over 7d).
pub(crate) fn primary_rolling_meter(
    usage: &ProviderAccountUsageSnapshot,
    now_ms: u64,
) -> Option<&ProviderAccountUsageMeter> {
    usage
        .meters
        .iter()
        .filter(|meter| {
            meter.kind == ProviderAccountUsageMeterKind::RollingLimit
                && meter.used_percent.is_some()
                && !meter.is_retired(now_ms)
        })
        .min_by_key(|meter| {
            (
                meter.window_duration_minutes.unwrap_or(u64::MAX),
                meter.meter_id.as_str(),
            )
        })
}

fn credit_currency(usage: Option<&ProviderAccountUsageSnapshot>) -> String {
    let meter_currency = usage.and_then(|snapshot| {
        snapshot.meters.iter().find_map(|meter| {
            if matches!(
                meter.kind,
                ProviderAccountUsageMeterKind::CreditBalance
                    | ProviderAccountUsageMeterKind::SpendLimit
                    | ProviderAccountUsageMeterKind::LocalCost
            ) {
                meter
                    .unit
                    .as_deref()
                    .map(str::trim)
                    .filter(|unit| unit.len() == 3 && unit.chars().all(|c| c.is_ascii_alphabetic()))
                    .map(|unit| unit.to_ascii_uppercase())
            } else {
                None
            }
        })
    });
    meter_currency.unwrap_or_else(|| "USD".to_string())
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// Rounds non-negative values to 2 decimal places via largest-remainder apportionment
/// so the rounded entries sum cleanly to `round2(target_sum)` with no rounding drift.
fn round2_to_target(values: &[f64], target_sum: f64) -> Vec<f64> {
    if values.is_empty() {
        return Vec::new();
    }
    let raw_sum: f64 = values.iter().copied().filter(|v| *v > 0.0).sum();
    let target_hundredths = (target_sum.max(0.0) * 100.0).round() as i64;
    if raw_sum <= 0.0 || target_hundredths <= 0 {
        return vec![0.0; values.len()];
    }
    let scaled: Vec<f64> = values
        .iter()
        .map(|v| (v.max(0.0) / raw_sum) * (target_hundredths as f64))
        .collect();
    let mut floors: Vec<i64> = scaled.iter().map(|v| v.floor() as i64).collect();
    let remainder = (target_hundredths - floors.iter().sum::<i64>()).max(0) as usize;
    let mut order: Vec<usize> = (0..values.len()).collect();
    order.sort_by(|&a, &b| {
        let frac_a = scaled[a] - (floors[a] as f64);
        let frac_b = scaled[b] - (floors[b] as f64);
        frac_b
            .partial_cmp(&frac_a)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.cmp(&b))
    });
    for idx in order.into_iter().take(remainder) {
        floors[idx] += 1;
    }
    floors.into_iter().map(|v| (v as f64) / 100.0).collect()
}

fn effective_span_hours(
    turns: &[UsageTurnRecord],
    first_activity_ms: Option<u64>,
    now_ms: u64,
) -> f64 {
    let earliest_turn = turns
        .iter()
        .filter(|turn| turn.recorded_at_ms > 0)
        .map(|turn| turn.recorded_at_ms)
        .min();
    let origin_ms = match (earliest_turn, first_activity_ms) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    let span_ms = match origin_ms {
        Some(start) if now_ms >= start => (now_ms - start).clamp(MIN_RATE_SPAN_MS, RATE_WINDOW_MS),
        _ => RATE_WINDOW_MS,
    };
    (span_ms as f64) / 3_600_000.0
}

fn token_totals_and_rate(
    turns: &[UsageTurnRecord],
    first_activity_ms: Option<u64>,
    now_ms: u64,
) -> (u64, u64) {
    let total_tokens = turns
        .iter()
        .fold(0u64, |sum, turn| sum.saturating_add(turn.total_tokens()));
    let window_start = now_ms.saturating_sub(RATE_WINDOW_MS);
    let recent_tokens = turns
        .iter()
        .filter(|turn| turn.recorded_at_ms >= window_start && turn.recorded_at_ms <= now_ms)
        .fold(0u64, |sum, turn| sum.saturating_add(turn.total_tokens()));
    if recent_tokens == 0 {
        return (total_tokens, 0);
    }
    let span_hours = effective_span_hours(turns, first_activity_ms, now_ms);
    let tokens_per_hour = ((recent_tokens as f64) / span_hours).round().max(0.0) as u64;
    (total_tokens, tokens_per_hour)
}

fn cost_totals_and_rate(
    turns: &[UsageTurnRecord],
    first_activity_ms: Option<u64>,
    now_ms: u64,
) -> (Option<u128>, Option<u128>) {
    let mut has_cost = false;
    let mut total = 0u128;
    let mut recent = 0u128;
    let window_start = now_ms.saturating_sub(RATE_WINDOW_MS);
    for turn in turns {
        if let Some(cost) = turn.cost_nanodollars {
            has_cost = true;
            total = total.saturating_add(cost);
            if turn.recorded_at_ms >= window_start && turn.recorded_at_ms <= now_ms {
                recent = recent.saturating_add(cost);
            }
        }
    }
    if !has_cost {
        return (None, None);
    }
    if recent == 0 {
        return (Some(total), Some(0));
    }
    let span_hours = effective_span_hours(turns, first_activity_ms, now_ms);
    let rate = ((recent as f64) / span_hours).round().max(0.0) as u128;
    (Some(total), Some(rate))
}

fn turn_weights(turns: &[&UsageTurnRecord]) -> Vec<u128> {
    let all_priced = !turns.is_empty() && turns.iter().all(|turn| turn.cost_nanodollars.is_some());
    turns
        .iter()
        .map(|turn| {
            if all_priced {
                turn.cost_nanodollars.unwrap_or(0).max(1)
            } else {
                turn.fallback_weight()
            }
        })
        .collect()
}

pub(crate) fn current_window_bounds(meter: &ProviderAccountUsageMeter, now_ms: u64) -> (u64, u64) {
    let duration_ms = meter
        .window_duration_minutes
        .map(|minutes| minutes.saturating_mul(60_000))
        .unwrap_or(5 * RATE_WINDOW_MS);
    let start_ms = match meter.resets_at_ms {
        Some(resets_at_ms) if resets_at_ms > duration_ms => resets_at_ms - duration_ms,
        _ => now_ms.saturating_sub(duration_ms),
    };
    (start_ms, now_ms.max(meter.observed_at_ms))
}

fn samples_in_window(
    meter: &ProviderAccountUsageMeter,
    samples: &[AccountMeterSample],
    window_start_ms: u64,
    window_end_ms: u64,
) -> Vec<(u64, f64)> {
    let mut points: Vec<(u64, f64)> = samples
        .iter()
        .filter(|sample| {
            sample.meter_id == meter.meter_id
                && sample.observed_at_ms >= window_start_ms
                && sample.observed_at_ms <= window_end_ms
                && match (meter.resets_at_ms, sample.resets_at_ms) {
                    (Some(a), Some(b)) => a.abs_diff(b) <= 5 * 60_000,
                    _ => true,
                }
        })
        .filter_map(|sample| sample.used_percent.map(|pct| (sample.observed_at_ms, pct)))
        .collect();
    if let Some(current_pct) = meter.used_percent {
        if !points.iter().any(|(ts, _)| *ts == meter.observed_at_ms) {
            points.push((meter.observed_at_ms, current_pct));
        }
    }
    points.sort_by_key(|(ts, _)| *ts);
    points.dedup_by_key(|(ts, _)| *ts);
    points
}

/// Attributes uncapped subscription window percentage points across all agents in the current
/// meter window in a single pass, returning `(total_window_pct, recent_hour_window_pct)` per
/// `(session_id, agent_id)`. Callers apply the account-level cap (`meter.used_percent`) so
/// multi-agent totals never exceed the account meter and relative shares are never skewed by
/// premature per-agent clamping.
fn attribute_subscription_percents_all(
    meter: &ProviderAccountUsageMeter,
    account_turns: &[UsageTurnRecord],
    samples: &[AccountMeterSample],
    now_ms: u64,
) -> Option<BTreeMap<(String, String), (f64, f64)>> {
    let (window_start_ms, window_end_ms) = current_window_bounds(meter, now_ms);
    let points = samples_in_window(meter, samples, window_start_ms, window_end_ms);
    if points.len() < 2 {
        if meter.used_percent.is_some_and(|pct| pct <= 0.0) {
            return Some(BTreeMap::new());
        }
        return None;
    }
    let window_turns: Vec<&UsageTurnRecord> = account_turns
        .iter()
        .filter(|turn| {
            turn.recorded_at_ms >= window_start_ms && turn.recorded_at_ms <= window_end_ms
        })
        .collect();
    let mut per_agent: BTreeMap<(String, String), (f64, f64)> = BTreeMap::new();
    if window_turns.is_empty() {
        return Some(per_agent);
    }

    let recent_start_ms = now_ms.saturating_sub(RATE_WINDOW_MS);
    let mut observed_pct_sum = 0.0f64;
    let mut observed_weight_sum = 0.0f64;

    let mut apportion = |delta_pct: f64, slice: &[&UsageTurnRecord]| {
        if delta_pct <= 0.0 || slice.is_empty() {
            return;
        }
        let weights = turn_weights(slice);
        let weight_total: u128 = weights.iter().copied().sum();
        if weight_total == 0 {
            return;
        }
        observed_pct_sum += delta_pct;
        observed_weight_sum += weight_total as f64;
        for (turn, weight) in slice.iter().zip(weights.iter()) {
            let share = delta_pct * (*weight as f64) / (weight_total as f64);
            let entry = per_agent
                .entry((turn.session_id.clone(), turn.agent_id.clone()))
                .or_insert((0.0, 0.0));
            entry.0 += share;
            if turn.recorded_at_ms >= recent_start_ms {
                entry.1 += share;
            }
        }
    };

    // Only attribute observed positive deltas between consecutive meter samples so pre-existing
    // usage from before our first observation is never blamed on Chariox agents.
    for pair in points.windows(2) {
        let (t0, p0) = pair[0];
        let (t1, p1) = pair[1];
        let delta = (p1 - p0).max(0.0);
        if delta <= 0.0 {
            continue;
        }
        let slice: Vec<&UsageTurnRecord> = window_turns
            .iter()
            .copied()
            .filter(|turn| turn.recorded_at_ms > t0 && turn.recorded_at_ms <= t1)
            .collect();
        apportion(delta, &slice);
    }

    // Trailing turns after the last meter observation: estimate using observed pct-per-weight ratio.
    if let Some((last_ts, _)) = points.last().copied() {
        let trailing: Vec<&UsageTurnRecord> = window_turns
            .iter()
            .copied()
            .filter(|turn| turn.recorded_at_ms > last_ts)
            .collect();
        if !trailing.is_empty() && observed_weight_sum > 0.0 {
            let pct_per_weight = observed_pct_sum / observed_weight_sum;
            let weights = turn_weights(&trailing);
            for (turn, weight) in trailing.iter().zip(weights.iter()) {
                let est = (*weight as f64) * pct_per_weight;
                let entry = per_agent
                    .entry((turn.session_id.clone(), turn.agent_id.clone()))
                    .or_insert((0.0, 0.0));
                entry.0 += est;
                if turn.recorded_at_ms >= recent_start_ms {
                    entry.1 += est;
                }
            }
        }
    }

    Some(per_agent)
}

fn attribute_subscription_percent(
    session_id: &str,
    agent_id: &str,
    meter: &ProviderAccountUsageMeter,
    account_turns: &[UsageTurnRecord],
    samples: &[AccountMeterSample],
    now_ms: u64,
) -> (Option<f64>, Option<f64>) {
    let Some(per_agent) =
        attribute_subscription_percents_all(meter, account_turns, samples, now_ms)
    else {
        return (None, None);
    };
    let cap = meter.used_percent.unwrap_or(100.0).clamp(0.0, 100.0);
    let total_raw: f64 = per_agent.values().map(|(total, _)| total.max(0.0)).sum();
    let scale = if total_raw > cap && total_raw > 0.0 {
        cap / total_raw
    } else {
        1.0
    };
    let (raw_total, raw_recent) = per_agent
        .get(&(session_id.to_owned(), agent_id.to_owned()))
        .copied()
        .unwrap_or((0.0, 0.0));
    let capped_total = (raw_total.max(0.0) * scale).clamp(0.0, cap);
    let capped_recent = (raw_recent.max(0.0) * scale).clamp(0.0, capped_total);
    (Some(round2(capped_total)), Some(capped_recent))
}

fn compute_account_top_agents_subscription(
    meter: &ProviderAccountUsageMeter,
    account_turns: &[UsageTurnRecord],
    samples: &[AccountMeterSample],
    now_ms: u64,
) -> Vec<AccountAgentUsageShare> {
    let (window_start_ms, window_end_ms) = current_window_bounds(meter, now_ms);
    let mut by_agent: BTreeMap<(String, String), Vec<UsageTurnRecord>> = BTreeMap::new();
    for turn in account_turns {
        if turn.recorded_at_ms >= window_start_ms && turn.recorded_at_ms <= window_end_ms {
            by_agent
                .entry((turn.session_id.clone(), turn.agent_id.clone()))
                .or_default()
                .push(turn.clone());
        }
    }
    if by_agent.is_empty() {
        return Vec::new();
    }
    let attributed = attribute_subscription_percents_all(meter, account_turns, samples, now_ms);
    struct Candidate {
        session_id: String,
        agent_id: String,
        raw_window_pct: f64,
        total_tokens: u64,
        tokens_per_hour: u64,
    }
    let mut candidates: Vec<Candidate> = by_agent
        .into_iter()
        .map(|((session_id, agent_id), turns)| {
            let raw_window_pct = attributed
                .as_ref()
                .and_then(|map| map.get(&(session_id.clone(), agent_id.clone())))
                .map_or(0.0, |(total, _)| total.max(0.0));
            let (total_tokens, tokens_per_hour) = token_totals_and_rate(&turns, None, now_ms);
            Candidate {
                session_id,
                agent_id,
                raw_window_pct,
                total_tokens,
                tokens_per_hour,
            }
        })
        .collect();

    let raw_pct_sum: f64 = candidates.iter().map(|c| c.raw_window_pct).sum();
    let cap = meter.used_percent.unwrap_or(100.0).clamp(0.0, 100.0);
    candidates.sort_by(|a, b| {
        b.raw_window_pct
            .partial_cmp(&a.raw_window_pct)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.total_tokens.cmp(&a.total_tokens))
            .then_with(|| a.session_id.cmp(&b.session_id))
            .then_with(|| a.agent_id.cmp(&b.agent_id))
    });

    let raw_weights: Vec<f64> = if raw_pct_sum > 0.0 {
        candidates.iter().map(|c| c.raw_window_pct).collect()
    } else {
        candidates
            .iter()
            .map(|c| c.total_tokens.max(1) as f64)
            .collect()
    };
    let share_percents = round2_to_target(&raw_weights, 100.0);
    let window_percents = if raw_pct_sum > 0.0 {
        round2_to_target(&raw_weights, round2(raw_pct_sum.min(cap)))
            .into_iter()
            .map(Some)
            .collect::<Vec<_>>()
    } else {
        vec![None; candidates.len()]
    };

    candidates
        .into_iter()
        .zip(share_percents)
        .zip(window_percents)
        .take(MAX_ACCOUNT_TOP_AGENTS)
        .map(
            |((candidate, share_percent), window_percent)| AccountAgentUsageShare {
                session_id: candidate.session_id,
                session_alias: None,
                agent_id: candidate.agent_id,
                agent_label: None,
                share_percent,
                window_percent,
                spend_nanodollars: None,
                total_tokens: candidate.total_tokens,
                tokens_per_hour: candidate.tokens_per_hour,
            },
        )
        .collect()
}

fn compute_account_top_agents_credit(
    account_turns: &[UsageTurnRecord],
    now_ms: u64,
) -> Vec<AccountAgentUsageShare> {
    let mut by_agent: BTreeMap<(String, String), Vec<UsageTurnRecord>> = BTreeMap::new();
    for turn in account_turns {
        by_agent
            .entry((turn.session_id.clone(), turn.agent_id.clone()))
            .or_default()
            .push(turn.clone());
    }
    if by_agent.is_empty() {
        return Vec::new();
    }
    struct Candidate {
        session_id: String,
        agent_id: String,
        spend_nanodollars: Option<u128>,
        total_tokens: u64,
        tokens_per_hour: u64,
    }
    let mut candidates: Vec<Candidate> = by_agent
        .into_iter()
        .map(|((session_id, agent_id), turns)| {
            let (total_tokens, tokens_per_hour) = token_totals_and_rate(&turns, None, now_ms);
            let (spend_nanodollars, _) = cost_totals_and_rate(&turns, None, now_ms);
            Candidate {
                session_id,
                agent_id,
                spend_nanodollars,
                total_tokens,
                tokens_per_hour,
            }
        })
        .collect();
    let all_priced = candidates
        .iter()
        .all(|c| c.spend_nanodollars.is_some_and(|v| v > 0));
    candidates.sort_by(|a, b| {
        let ord = if all_priced {
            b.spend_nanodollars.cmp(&a.spend_nanodollars)
        } else {
            b.total_tokens.cmp(&a.total_tokens)
        };
        ord.then_with(|| b.total_tokens.cmp(&a.total_tokens))
            .then_with(|| a.session_id.cmp(&b.session_id))
            .then_with(|| a.agent_id.cmp(&b.agent_id))
    });
    let raw_weights: Vec<f64> = candidates
        .iter()
        .map(|c| {
            if all_priced {
                c.spend_nanodollars.unwrap_or(1) as f64
            } else {
                c.total_tokens.max(1) as f64
            }
        })
        .collect();
    let share_percents = round2_to_target(&raw_weights, 100.0);
    candidates
        .into_iter()
        .zip(share_percents)
        .take(MAX_ACCOUNT_TOP_AGENTS)
        .map(|(candidate, share_percent)| AccountAgentUsageShare {
            session_id: candidate.session_id,
            session_alias: None,
            agent_id: candidate.agent_id,
            agent_label: None,
            share_percent,
            window_percent: None,
            spend_nanodollars: candidate.spend_nanodollars.map(|v| v.to_string()),
            total_tokens: candidate.total_tokens,
            tokens_per_hour: candidate.tokens_per_hour,
        })
        .collect()
}

/// Computes aggregated usage and burn rate for one provider account (Settings > Accounts).
pub(crate) fn compute_account_summary(
    account_usage: &ProviderAccountUsageSnapshot,
    account_turns: &[UsageTurnRecord],
    samples: &[AccountMeterSample],
    now_ms: u64,
) -> Option<AccountUsageSummary> {
    let (total_tokens, tokens_per_hour) = token_totals_and_rate(account_turns, None, now_ms);

    if let Some(meter) = primary_rolling_meter(account_usage, now_ms) {
        let (window_start_ms, window_end_ms) = current_window_bounds(meter, now_ms);
        let points = samples_in_window(meter, samples, window_start_ms, window_end_ms);
        let recent_start_ms = now_ms.saturating_sub(RATE_WINDOW_MS);
        let recent_points: Vec<(u64, f64)> = points
            .iter()
            .copied()
            .filter(|(ts, _)| *ts >= recent_start_ms)
            .collect();
        let percent_per_hour = if recent_points.len() >= 2 {
            let (t0, p0) = recent_points[0];
            let (t1, p1) = *recent_points.last().unwrap();
            let delta = (p1 - p0).max(0.0);
            let span_hours = (t1.saturating_sub(t0).max(MIN_RATE_SPAN_MS) as f64) / 3_600_000.0;
            Some(round2(delta / span_hours))
        } else if points.len() >= 2 {
            let (t0, p0) = points[points.len() - 2];
            let (t1, p1) = points[points.len() - 1];
            if t1 >= recent_start_ms {
                let delta = (p1 - p0).max(0.0);
                let span_hours = (t1.saturating_sub(t0).max(MIN_RATE_SPAN_MS) as f64) / 3_600_000.0;
                Some(round2(delta / span_hours))
            } else {
                Some(0.0)
            }
        } else if meter.used_percent.is_some_and(|pct| pct <= 0.0) {
            Some(0.0)
        } else {
            // Fewer than two observed samples cannot separate a pre-existing baseline from burn.
            None
        };

        let top_agents =
            compute_account_top_agents_subscription(meter, account_turns, samples, now_ms);
        return Some(AccountUsageSummary {
            unit_kind: UsageUnitKind::Subscription,
            meter_id: Some(meter.meter_id.clone()),
            meter_label: Some(meter.label.clone()),
            used_percent: meter.used_percent.map(round2),
            percent_per_hour,
            currency: None,
            spend_nanodollars: None,
            spend_nanodollars_per_hour: None,
            total_tokens,
            tokens_per_hour,
            rate_window_secs: RATE_WINDOW_SECS,
            top_agents,
        });
    }

    let has_credit_meter = account_usage.meters.iter().any(|meter| {
        matches!(
            meter.kind,
            ProviderAccountUsageMeterKind::CreditBalance
                | ProviderAccountUsageMeterKind::SpendLimit
                | ProviderAccountUsageMeterKind::LocalCost
        )
    });
    if !has_credit_meter && account_turns.is_empty() {
        return None;
    }
    let (spend_total, spend_rate) = cost_totals_and_rate(account_turns, None, now_ms);
    let top_agents = compute_account_top_agents_credit(account_turns, now_ms);
    Some(AccountUsageSummary {
        unit_kind: UsageUnitKind::Credit,
        meter_id: None,
        meter_label: None,
        used_percent: None,
        percent_per_hour: None,
        currency: Some(credit_currency(Some(account_usage))),
        spend_nanodollars: spend_total.map(|value| value.to_string()),
        spend_nanodollars_per_hour: spend_rate.map(|value| value.to_string()),
        total_tokens,
        tokens_per_hour,
        rate_window_secs: RATE_WINDOW_SECS,
        top_agents,
    })
}

/// Computes per-agent total consumption and burn rate in the account's account unit plus tokens.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_agent_consumption(
    session_id: &str,
    agent_id: &str,
    agent_created_at_ms: Option<u64>,
    account_profile: Option<&str>,
    account_label: Option<&str>,
    account_usage: Option<&ProviderAccountUsageSnapshot>,
    agent_turns: &[UsageTurnRecord],
    account_turns: &[UsageTurnRecord],
    samples: &[AccountMeterSample],
    now_ms: u64,
) -> Option<AgentConsumptionSummary> {
    if agent_turns.is_empty() {
        return None;
    }
    let (total_tokens, tokens_per_hour) =
        token_totals_and_rate(agent_turns, agent_created_at_ms, now_ms);

    if let Some(meter) = account_usage.and_then(|usage| primary_rolling_meter(usage, now_ms)) {
        let scope_turns = if account_turns.is_empty() {
            agent_turns
        } else {
            account_turns
        };
        let (window_percent, recent_pct) = attribute_subscription_percent(
            session_id,
            agent_id,
            meter,
            scope_turns,
            samples,
            now_ms,
        );
        let span_hours = effective_span_hours(agent_turns, agent_created_at_ms, now_ms);
        let window_percent_per_hour = recent_pct.map(|pct| {
            if pct <= 0.0 {
                0.0
            } else {
                round2(pct / span_hours)
            }
        });
        return Some(AgentConsumptionSummary {
            unit_kind: UsageUnitKind::Subscription,
            account_profile: account_profile.map(str::to_string),
            account_label: account_label.map(str::to_string),
            meter_id: Some(meter.meter_id.clone()),
            meter_label: Some(meter.label.clone()),
            window_percent,
            window_percent_per_hour,
            currency: None,
            cost_nanodollars: None,
            cost_nanodollars_per_hour: None,
            total_tokens,
            tokens_per_hour,
            rate_window_secs: RATE_WINDOW_SECS,
        });
    }

    let (cost_total, cost_rate) = cost_totals_and_rate(agent_turns, agent_created_at_ms, now_ms);
    Some(AgentConsumptionSummary {
        unit_kind: UsageUnitKind::Credit,
        account_profile: account_profile.map(str::to_string),
        account_label: account_label.map(str::to_string),
        meter_id: None,
        meter_label: None,
        window_percent: None,
        window_percent_per_hour: None,
        currency: Some(credit_currency(account_usage)),
        cost_nanodollars: cost_total.map(|value| value.to_string()),
        cost_nanodollars_per_hour: cost_rate.map(|value| value.to_string()),
        total_tokens,
        tokens_per_hour,
        rate_window_secs: RATE_WINDOW_SECS,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_profile::{
        ProviderAccountUsageAvailability, ProviderAccountUsageMeterScope,
        ProviderAccountUsageMeterState,
    };

    fn sub_usage(
        used_percent: f64,
        observed_at_ms: u64,
        resets_at_ms: u64,
    ) -> ProviderAccountUsageSnapshot {
        ProviderAccountUsageSnapshot {
            profile_id: "sub-1".into(),
            provider: "claude".into(),
            availability: ProviderAccountUsageAvailability::Available,
            meters: vec![ProviderAccountUsageMeter {
                meter_id: "session_5h".into(),
                label: "5-hour window".into(),
                service_id: None,
                kind: ProviderAccountUsageMeterKind::RollingLimit,
                scope: ProviderAccountUsageMeterScope::Account,
                used_percent: Some(used_percent),
                used: None,
                remaining: None,
                total: None,
                unit: Some("percent".into()),
                window_duration_minutes: Some(300),
                resets_at_ms: Some(resets_at_ms),
                state: ProviderAccountUsageMeterState::Healthy,
                source: "claude.native_usage".into(),
                observed_at_ms,
            }],
            observed_at_ms: Some(observed_at_ms),
            source: "claude.native_usage".into(),
            management_url: None,
        }
    }

    fn turn(
        agent: &str,
        at_ms: u64,
        input: u64,
        output: u64,
        cost: Option<u128>,
    ) -> UsageTurnRecord {
        UsageTurnRecord {
            session_id: "room-1".into(),
            agent_id: agent.into(),
            provider: "claude".into(),
            model: "claude-sonnet-5-5".into(),
            account_profile: Some("sub-1".into()),
            recorded_at_ms: at_ms,
            tokens: ModelTokenCounts {
                input_tokens: input,
                output_tokens: output,
                cached_input_tokens: 0,
                cache_write_input_tokens: 0,
            },
            cost_nanodollars: cost,
        }
    }

    #[test]
    fn subscription_attribution_splits_observed_window_delta_by_cost_and_excludes_preexisting_baseline(
    ) {
        let t0 = 1_700_000_000_000u64;
        let resets = t0 + 4 * 3_600_000;
        let now = t0 + 30 * 60_000; // 30 minutes elapsed -> 0.5h
        let usage = sub_usage(46.0, now, resets);
        // Baseline 40% existed BEFORE either agent ran; delta is 6.0%.
        let samples = vec![
            AccountMeterSample {
                meter_id: "session_5h".into(),
                observed_at_ms: t0,
                resets_at_ms: Some(resets),
                window_duration_minutes: Some(300),
                used_percent: Some(40.0),
                used_amount: None,
                unit: Some("percent".into()),
            },
            AccountMeterSample {
                meter_id: "session_5h".into(),
                observed_at_ms: now,
                resets_at_ms: Some(resets),
                window_duration_minutes: Some(300),
                used_percent: Some(46.0),
                used_amount: None,
                unit: Some("percent".into()),
            },
        ];
        // Agent A spent 3x as much as Agent B during (t0, now] -> 4.5% vs 1.5%.
        let turns = vec![
            turn(
                "agent-a",
                t0 + 10 * 60_000,
                30_000,
                3_000,
                Some(300_000_000),
            ),
            turn(
                "agent-b",
                t0 + 20 * 60_000,
                10_000,
                1_000,
                Some(100_000_000),
            ),
        ];
        let a_turns: Vec<_> = turns
            .iter()
            .filter(|t| t.agent_id == "agent-a")
            .cloned()
            .collect();
        let summary_a = compute_agent_consumption(
            "room-1",
            "agent-a",
            Some(t0),
            Some("sub-1"),
            Some("Work"),
            Some(&usage),
            &a_turns,
            &turns,
            &samples,
            now,
        )
        .unwrap();
        assert_eq!(summary_a.unit_kind, UsageUnitKind::Subscription);
        assert_eq!(summary_a.window_percent, Some(4.5));
        assert_eq!(summary_a.window_percent_per_hour, Some(9.0));
        assert_eq!(summary_a.total_tokens, 33_000);
        assert_eq!(summary_a.tokens_per_hour, 66_000);

        let account = compute_account_summary(&usage, &turns, &samples, now).unwrap();
        assert_eq!(account.unit_kind, UsageUnitKind::Subscription);
        assert_eq!(account.used_percent, Some(46.0));
        assert_eq!(account.percent_per_hour, Some(12.0));
        assert_eq!(account.total_tokens, 44_000);
        assert_eq!(account.tokens_per_hour, 132_000);
    }

    #[test]
    fn credit_account_reports_money_and_token_rates_in_currency() {
        let t0 = 1_700_000_000_000u64;
        let now = t0 + 30 * 60_000;
        let turns = vec![turn(
            "agent-api",
            t0 + 5 * 60_000,
            50_000,
            10_000,
            Some(250_000_000),
        )];
        let summary = compute_agent_consumption(
            "room-1",
            "agent-api",
            Some(t0),
            Some("api-key-1"),
            Some("API Key"),
            None,
            &turns,
            &turns,
            &[],
            now,
        )
        .unwrap();
        assert_eq!(summary.unit_kind, UsageUnitKind::Credit);
        assert_eq!(summary.currency.as_deref(), Some("USD"));
        assert_eq!(summary.cost_nanodollars.as_deref(), Some("250000000"));
        assert_eq!(
            summary.cost_nanodollars_per_hour.as_deref(),
            Some("500000000")
        );
        assert_eq!(summary.total_tokens, 60_000);
        assert_eq!(summary.tokens_per_hour, 120_000);
    }

    #[test]
    fn single_sample_baseline_omits_rate_and_does_not_blame_agent_for_preexisting_usage() {
        let t0 = 1_700_000_000_000u64;
        let resets = t0 + 4 * 3_600_000;
        let now = t0 + 2 * 60_000;
        // Account already had 40% used before Chariox observed any baseline; one turn ran 2m ago.
        let usage = sub_usage(40.0, now, resets);
        let turns = vec![turn(
            "agent-a",
            t0 + 60_000,
            10_000,
            1_000,
            Some(100_000_000),
        )];

        let account = compute_account_summary(&usage, &turns, &[], now).unwrap();
        assert_eq!(account.unit_kind, UsageUnitKind::Subscription);
        assert_eq!(account.used_percent, Some(40.0));
        assert_eq!(account.percent_per_hour, None);

        let agent = compute_agent_consumption(
            "room-1",
            "agent-a",
            Some(t0),
            Some("sub-1"),
            Some("Work"),
            Some(&usage),
            &turns,
            &turns,
            &[],
            now,
        )
        .unwrap();
        assert_eq!(agent.unit_kind, UsageUnitKind::Subscription);
        assert_eq!(agent.window_percent, None);
        assert_eq!(agent.window_percent_per_hour, None);
        assert_eq!(agent.total_tokens, 11_000);
    }

    #[test]
    fn multi_hour_two_sample_delta_uses_actual_elapsed_hours_not_one_hour_clamp() {
        let t0 = 1_700_000_000_000u64;
        let now = t0 + 4 * 3_600_000;
        let resets = t0 + 5 * 3_600_000;
        let usage = sub_usage(60.0, now, resets);
        let samples = vec![
            AccountMeterSample {
                meter_id: "session_5h".into(),
                observed_at_ms: t0,
                resets_at_ms: Some(resets),
                window_duration_minutes: Some(300),
                used_percent: Some(20.0),
                used_amount: None,
                unit: Some("percent".into()),
            },
            AccountMeterSample {
                meter_id: "session_5h".into(),
                observed_at_ms: now,
                resets_at_ms: Some(resets),
                window_duration_minutes: Some(300),
                used_percent: Some(60.0),
                used_amount: None,
                unit: Some("percent".into()),
            },
        ];
        let account = compute_account_summary(&usage, &[], &samples, now).unwrap();
        assert_eq!(account.percent_per_hour, Some(10.0));
    }

    #[test]
    fn row536_three_active_agents_subscription_shares_add_up_to_window_use() {
        let t0 = 1_700_000_000_000u64;
        let now = t0 + 30 * 60_000;
        let resets = t0 + 5 * 3_600_000;
        let usage = sub_usage(30.0, now, resets);
        let samples = vec![
            AccountMeterSample {
                meter_id: "session_5h".into(),
                observed_at_ms: t0,
                resets_at_ms: Some(resets),
                window_duration_minutes: Some(300),
                used_percent: Some(0.0),
                used_amount: None,
                unit: Some("percent".into()),
            },
            AccountMeterSample {
                meter_id: "session_5h".into(),
                observed_at_ms: now,
                resets_at_ms: Some(resets),
                window_duration_minutes: Some(300),
                used_percent: Some(30.0),
                used_amount: None,
                unit: Some("percent".into()),
            },
        ];
        let turns = vec![
            turn(
                "agent-mid",
                t0 + 5 * 60_000,
                30_000,
                3_000,
                Some(300_000_000),
            ),
            turn(
                "agent-top",
                t0 + 10 * 60_000,
                50_000,
                5_000,
                Some(500_000_000),
            ),
            turn(
                "agent-low",
                t0 + 15 * 60_000,
                20_000,
                2_000,
                Some(200_000_000),
            ),
        ];
        let account = compute_account_summary(&usage, &turns, &samples, now).unwrap();
        assert_eq!(account.used_percent, Some(30.0));
        assert_eq!(account.top_agents.len(), 3);
        assert_eq!(
            account
                .top_agents
                .iter()
                .map(|a| a.agent_id.as_str())
                .collect::<Vec<_>>(),
            vec!["agent-top", "agent-mid", "agent-low"]
        );
        let window_sum: f64 = account
            .top_agents
            .iter()
            .map(|a| a.window_percent.unwrap())
            .sum();
        let share_sum: f64 = account.top_agents.iter().map(|a| a.share_percent).sum();
        assert_eq!(round2(window_sum), 30.0);
        assert_eq!(round2(share_sum), 100.0);
        assert_eq!(account.top_agents[0].window_percent, Some(15.0));
        assert_eq!(account.top_agents[1].window_percent, Some(9.0));
        assert_eq!(account.top_agents[2].window_percent, Some(6.0));
    }

    #[test]
    fn row536_three_active_agents_equal_thirds_keep_exact_sum() {
        let t0 = 1_700_000_000_000u64;
        let now = t0 + 20 * 60_000;
        let usage = ProviderAccountUsageSnapshot {
            profile_id: "opencode-1".into(),
            provider: "opencode".into(),
            availability: ProviderAccountUsageAvailability::Unavailable,
            source: "opencode".into(),
            observed_at_ms: None,
            meters: Vec::new(),
            management_url: None,
        };
        let turns = vec![
            turn("agent-c", t0 + 2 * 60_000, 10_000, 0, None),
            turn("agent-a", t0 + 4 * 60_000, 10_000, 0, None),
            turn("agent-b", t0 + 6 * 60_000, 10_000, 0, None),
        ];
        let account = compute_account_summary(&usage, &turns, &[], now).unwrap();
        assert_eq!(account.unit_kind, UsageUnitKind::Credit);
        assert_eq!(account.top_agents.len(), 3);
        let share_sum: f64 = account.top_agents.iter().map(|a| a.share_percent).sum();
        assert_eq!(round2(share_sum), 100.0);
        assert_eq!(
            account
                .top_agents
                .iter()
                .map(|a| a.agent_id.as_str())
                .collect::<Vec<_>>(),
            vec!["agent-a", "agent-b", "agent-c"]
        );
    }

    #[test]
    fn row536_trailing_turns_after_latest_meter_sample_cap_total_window_percent_and_preserve_shares(
    ) {
        let t0 = 1_700_000_000_000u64;
        let t1 = t0 + 10 * 60_000;
        let now = t1 + 4 * 60_000;
        let resets = t0 + 5 * 3_600_000;
        let usage = sub_usage(40.0, t1, resets);
        let samples = vec![
            AccountMeterSample {
                meter_id: "session_5h".into(),
                observed_at_ms: t0,
                resets_at_ms: Some(resets),
                window_duration_minutes: Some(300),
                used_percent: Some(0.0),
                used_amount: None,
                unit: Some("percent".into()),
            },
            AccountMeterSample {
                meter_id: "session_5h".into(),
                observed_at_ms: t1,
                resets_at_ms: Some(resets),
                window_duration_minutes: Some(300),
                used_percent: Some(40.0),
                used_amount: None,
                unit: Some("percent".into()),
            },
        ];
        // Three agents each ran 10k tokens during [t0, t1] (meter 0% -> 40%), then heavy trailing
        // turns after t1 before the next 5-minute meter refresh (agent-heavy ran 5x more trailing
        // tokens than the others).
        let turns = vec![
            turn("agent-heavy", t0 + 2 * 60_000, 10_000, 0, Some(10_000_000)),
            turn("agent-mid", t0 + 4 * 60_000, 10_000, 0, Some(10_000_000)),
            turn("agent-low", t0 + 6 * 60_000, 10_000, 0, Some(10_000_000)),
            turn("agent-heavy", t1 + 60_000, 50_000, 0, Some(50_000_000)),
            turn("agent-mid", t1 + 2 * 60_000, 20_000, 0, Some(20_000_000)),
            turn("agent-low", t1 + 3 * 60_000, 10_000, 0, Some(10_000_000)),
        ];
        let account = compute_account_summary(&usage, &turns, &samples, now).unwrap();
        assert_eq!(account.used_percent, Some(40.0));
        let window_sum: f64 = account
            .top_agents
            .iter()
            .map(|a| a.window_percent.unwrap())
            .sum();
        let share_sum: f64 = account.top_agents.iter().map(|a| a.share_percent).sum();
        assert_eq!(
            round2(window_sum),
            40.0,
            "sum of top_agents.window_percent must never exceed account.used_percent"
        );
        assert_eq!(round2(share_sum), 100.0);
        // Uncapped work ratios are 60 : 30 : 20 -> 54.55% : 27.27% : 18.18% (not skewed by clamping!).
        assert_eq!(account.top_agents[0].agent_id, "agent-heavy");
        assert!(
            account.top_agents[0].share_percent > 54.0
                && account.top_agents[0].share_percent < 55.0,
            "heavy agent must keep its true ~54.55% share, got {}",
            account.top_agents[0].share_percent
        );
        assert!(
            account.top_agents[1].share_percent > 27.0
                && account.top_agents[1].share_percent < 28.0,
            "mid agent must keep its true ~27.27% share, got {}",
            account.top_agents[1].share_percent
        );
    }
}
