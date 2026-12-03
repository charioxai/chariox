use serde::{Deserialize, Serialize};

use super::{Result, ScheduledEventError};

const MINUTE_MS: i64 = 60_000;
const DAY_MINUTES: i64 = 1_440;
/// Maximum forward scan window when searching for the next cron match (~4 years covering leap years).
const MAX_CRON_SEARCH_DAYS: i64 = 366 * 4 + 2;

/// Cadence specification for a durable App schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScheduleSpec {
    Interval { interval_ms: u64 },
    Cron { expr: String },
}

/// Result of advancing a due schedule across a potential downtime window with single-occurrence coalescing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct CoalescedAdvance {
    pub slot_ms: i64,
    pub next_fire_at_ms: i64,
    pub missed_fires_in_gap: u64,
}

/// Coalesces any missed interval ticks into at most ONE due slot `<= now_ms` and advances
/// `next_fire_at_ms` strictly past `now_ms`.
pub(super) fn advance_interval_coalesced(
    due_at_ms: i64,
    interval_ms: i64,
    now_ms: i64,
) -> Result<CoalescedAdvance> {
    if interval_ms <= 0 || due_at_ms > now_ms {
        return Err(ScheduledEventError::InvalidSchedule(
            "invalid interval advance state".to_string(),
        ));
    }
    let elapsed = now_ms - due_at_ms;
    let skipped = elapsed / interval_ms;
    let slot_ms = due_at_ms + skipped * interval_ms;
    let next_fire_at_ms = slot_ms.checked_add(interval_ms).ok_or_else(|| {
        ScheduledEventError::InvalidSchedule("next_fire_at_ms overflow".to_string())
    })?;
    Ok(CoalescedAdvance {
        slot_ms,
        next_fire_at_ms,
        missed_fires_in_gap: skipped as u64,
    })
}

/// Advances a dormant interval schedule strictly into the future (`> now_ms`) without emitting a burst.
pub(super) fn rearm_interval_future(
    prev_next_ms: i64,
    interval_ms: i64,
    now_ms: i64,
) -> Result<i64> {
    if interval_ms <= 0 {
        return Err(ScheduledEventError::InvalidSchedule(
            "interval_ms must be positive".to_string(),
        ));
    }
    if prev_next_ms > now_ms {
        return Ok(prev_next_ms);
    }
    let elapsed = now_ms - prev_next_ms;
    let steps = (elapsed / interval_ms) + 1;
    prev_next_ms
        .checked_add(steps * interval_ms)
        .ok_or_else(|| ScheduledEventError::InvalidSchedule("next_fire_at_ms overflow".to_string()))
}

/// Standard 5-field UTC cron schedule (`minute hour day-of-month month day-of-week`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronSchedule {
    minutes: u64,       // bits 0..=59
    hours: u32,         // bits 0..=23
    days_of_month: u32, // bits 1..=31
    months: u16,        // bits 1..=12
    days_of_week: u8,   // bits 0..=6 (0 = Sunday)
    dom_wildcard: bool,
    dow_wildcard: bool,
}

impl CronSchedule {
    /// Parses a 5-field UTC cron expression (`*`, `*/step`, `N`, `A-B`, `A-B/step`, comma lists).
    pub fn parse(expr: &str) -> Result<Self> {
        let fields: Vec<&str> = expr.split_whitespace().collect();
        if fields.len() != 5 {
            return Err(ScheduledEventError::InvalidSchedule(
                "cron expression must have exactly 5 whitespace-separated fields".to_string(),
            ));
        }
        let (minutes, _) = parse_field(fields[0], 0, 59, false)?;
        let (hours, _) = parse_field(fields[1], 0, 23, false)?;
        let (days_of_month, dom_wildcard) = parse_field(fields[2], 1, 31, false)?;
        let (months, _) = parse_field(fields[3], 1, 12, false)?;
        let (days_of_week, dow_wildcard) = parse_field(fields[4], 0, 7, true)?;

        let sched = Self {
            minutes,
            hours: hours as u32,
            days_of_month: days_of_month as u32,
            months: months as u16,
            days_of_week: days_of_week as u8,
            dom_wildcard,
            dow_wildcard,
        };
        // Verify at least one calendar date can ever match (rejects e.g. Feb 31).
        sched.next_after_ms(0)?;
        Ok(sched)
    }

    /// Computes the next UTC minute timestamp strictly greater than `after_ms`.
    pub fn next_after_ms(&self, after_ms: i64) -> Result<i64> {
        let start_min = after_ms.div_euclid(MINUTE_MS) + 1;
        let day = start_min.div_euclid(DAY_MINUTES);
        let start_minute_of_day = start_min.rem_euclid(DAY_MINUTES) as u32;

        for offset in 0..MAX_CRON_SEARCH_DAYS {
            let cur_day = day + offset;
            if !self.day_matches(cur_day) {
                continue;
            }
            let min_start = if offset == 0 { start_minute_of_day } else { 0 };
            let start_hour = min_start / 60;
            let start_min_in_hour = min_start % 60;
            for hour in start_hour..24 {
                if (self.hours & (1u32 << hour)) == 0 {
                    continue;
                }
                let m0 = if hour == start_hour {
                    start_min_in_hour
                } else {
                    0
                };
                for minute in m0..60 {
                    if (self.minutes & (1u64 << minute)) != 0 {
                        let total_minutes = cur_day * DAY_MINUTES + (hour * 60 + minute) as i64;
                        return total_minutes.checked_mul(MINUTE_MS).ok_or_else(|| {
                            ScheduledEventError::InvalidSchedule(
                                "cron timestamp overflow".to_string(),
                            )
                        });
                    }
                }
            }
        }
        Err(ScheduledEventError::InvalidSchedule(
            "cron expression has no matching calendar date within 4 years".to_string(),
        ))
    }

    /// Coalesces any missed cron occurrences between `due_at_ms` and `now_ms` into at most
    /// ONE due slot `<= now_ms`, returning accurate `missed_fires_in_gap` and the next future slot.
    pub(super) fn advance_coalesced(
        &self,
        due_at_ms: i64,
        now_ms: i64,
    ) -> Result<CoalescedAdvance> {
        if due_at_ms > now_ms {
            return Err(ScheduledEventError::InvalidSchedule(
                "cron schedule is not yet due".to_string(),
            ));
        }
        let mut slot_ms = due_at_ms;
        let mut missed = 0u64;
        // Count skipped matching slots cleanly up to `now_ms`.
        loop {
            let candidate = self.next_after_ms(slot_ms)?;
            if candidate > now_ms {
                return Ok(CoalescedAdvance {
                    slot_ms,
                    next_fire_at_ms: candidate,
                    missed_fires_in_gap: missed,
                });
            }
            slot_ms = candidate;
            missed += 1;
            // Guard against pathological multi-decade clock jumps in one loop.
            if missed >= 1_000_000 {
                let next_fire_at_ms = self.next_after_ms(now_ms)?;
                return Ok(CoalescedAdvance {
                    slot_ms: now_ms.div_euclid(MINUTE_MS) * MINUTE_MS,
                    next_fire_at_ms,
                    missed_fires_in_gap: missed,
                });
            }
        }
    }

    fn day_matches(&self, days_since_epoch: i64) -> bool {
        let (_year, month, dom) = civil_from_days(days_since_epoch);
        if (self.months & (1u16 << month)) == 0 {
            return false;
        }
        // 1970-01-01 was a Thursday (4).
        let dow = (days_since_epoch + 4).rem_euclid(7) as u8;
        let dom_match = (self.days_of_month & (1u32 << dom)) != 0;
        let dow_match = (self.days_of_week & (1u8 << dow)) != 0;
        if self.dom_wildcard && self.dow_wildcard {
            true
        } else if self.dom_wildcard {
            dow_match
        } else if self.dow_wildcard {
            dom_match
        } else {
            // Standard Vixie cron semantics when both DOM and DOW are restricted: union.
            dom_match || dow_match
        }
    }
}

fn parse_field(field: &str, min: u32, max: u32, fold_sunday: bool) -> Result<(u64, bool)> {
    if field.is_empty() {
        return Err(ScheduledEventError::InvalidSchedule(
            "empty cron field".to_string(),
        ));
    }
    let wildcard = field == "*";
    let mut mask = 0u64;
    for part in field.split(',') {
        if part.is_empty() {
            return Err(ScheduledEventError::InvalidSchedule(format!(
                "empty cron list item in '{field}'"
            )));
        }
        let (range_part, step) = match part.split_once('/') {
            Some((lhs, rhs)) => {
                let step: u32 = rhs.parse().map_err(|_| {
                    ScheduledEventError::InvalidSchedule(format!("invalid cron step '{rhs}'"))
                })?;
                if step == 0 || step > max.max(1) {
                    return Err(ScheduledEventError::InvalidSchedule(format!(
                        "cron step out of range: '{rhs}'"
                    )));
                }
                (lhs, step)
            }
            None => (part, 1),
        };
        let (start, end) = if range_part == "*" {
            (min, max)
        } else if let Some((a, b)) = range_part.split_once('-') {
            let start: u32 = a.parse().map_err(|_| {
                ScheduledEventError::InvalidSchedule(format!("invalid cron range start '{a}'"))
            })?;
            let end: u32 = b.parse().map_err(|_| {
                ScheduledEventError::InvalidSchedule(format!("invalid cron range end '{b}'"))
            })?;
            if start < min || end > max || start > end {
                return Err(ScheduledEventError::InvalidSchedule(format!(
                    "cron range {start}-{end} outside {min}..={max}"
                )));
            }
            (start, end)
        } else {
            let val: u32 = range_part.parse().map_err(|_| {
                ScheduledEventError::InvalidSchedule(format!("invalid cron value '{range_part}'"))
            })?;
            if val < min || val > max {
                return Err(ScheduledEventError::InvalidSchedule(format!(
                    "cron value {val} outside {min}..={max}"
                )));
            }
            if part.contains('/') {
                (val, max)
            } else {
                (val, val)
            }
        };
        let mut cur = start;
        while cur <= end {
            let bit = if fold_sunday && cur == 7 { 0 } else { cur };
            mask |= 1u64 << bit;
            cur = match cur.checked_add(step) {
                Some(next) => next,
                None => break,
            };
        }
    }
    if mask == 0 {
        return Err(ScheduledEventError::InvalidSchedule(format!(
            "cron field '{field}' matched no values"
        )));
    }
    Ok((mask, wildcard))
}

/// Howard Hinnant's exact civil-from-days algorithm (UTC proleptic Gregorian calendar).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    (year, m as u32, d as u32)
}
