use serde::{Deserialize, Serialize};

use super::{Result, ScheduledEventError};

const MINUTE_MS: i64 = 60_000;
const DAY_MINUTES: i64 = 1_440;
/// Exact period of the proleptic Gregorian calendar including day-of-week (400 years = 20,871 weeks).
const GREGORIAN_CYCLE_DAYS: i64 = 146_097;
/// Maximum forward/backward scan window when searching for a matching cron date (~4 years covering leap years).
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
    pub missed_fires_truncated: bool,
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
        missed_fires_truncated: false,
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

    /// Computes the latest matching UTC minute timestamp `<= at_ms`.
    pub fn prev_or_eq_ms(&self, at_ms: i64) -> Result<i64> {
        let start_min = at_ms.div_euclid(MINUTE_MS);
        let day = start_min.div_euclid(DAY_MINUTES);
        let start_minute_of_day = start_min.rem_euclid(DAY_MINUTES) as u32;

        for offset in 0..MAX_CRON_SEARCH_DAYS {
            let cur_day = day - offset;
            if !self.day_matches(cur_day) {
                continue;
            }
            let min_end = if offset == 0 {
                start_minute_of_day
            } else {
                (DAY_MINUTES - 1) as u32
            };
            let end_hour = min_end / 60;
            let end_min_in_hour = min_end % 60;
            for hour in (0..=end_hour).rev() {
                if (self.hours & (1u32 << hour)) == 0 {
                    continue;
                }
                let m_hi = if hour == end_hour {
                    end_min_in_hour
                } else {
                    59
                };
                for minute in (0..=m_hi).rev() {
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
    /// ONE real matching cron slot `<= now_ms`, counting missed slots through exact calendar
    /// and time-of-day blocks so even multi-decade downtime lands on an exact matching slot.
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
        let next_fire_at_ms = self.next_after_ms(now_ms)?;
        let last_slot_ms = self.prev_or_eq_ms(now_ms)?;
        let slot_ms = if last_slot_ms < due_at_ms {
            due_at_ms
        } else {
            last_slot_ms
        };
        let (missed_fires_in_gap, missed_fires_truncated) =
            self.count_matches_in_half_open_minutes(due_at_ms, slot_ms);
        Ok(CoalescedAdvance {
            slot_ms,
            next_fire_at_ms,
            missed_fires_in_gap,
            missed_fires_truncated,
        })
    }

    /// Counts matching cron slots in the half-open interval `[start_ms, end_ms)` using
    /// day-level and 400-year Gregorian cycle blocks (exact weekday + leap-year period).
    fn count_matches_in_half_open_minutes(&self, start_ms: i64, end_ms: i64) -> (u64, bool) {
        let start_min = start_ms.div_euclid(MINUTE_MS);
        let end_min = end_ms.div_euclid(MINUTE_MS);
        if end_min <= start_min {
            return (0, false);
        }
        let start_day = start_min.div_euclid(DAY_MINUTES);
        let start_mod = start_min.rem_euclid(DAY_MINUTES) as u32;
        let end_day = end_min.div_euclid(DAY_MINUTES);
        let end_mod = end_min.rem_euclid(DAY_MINUTES) as u32;

        if start_day == end_day {
            if !self.day_matches(start_day) {
                return (0, false);
            }
            return (self.count_day_minutes(start_mod, end_mod), false);
        }

        let mut total = 0u64;
        let mut truncated = false;
        let mut add = |delta: Option<u64>| match delta.and_then(|d| total.checked_add(d)) {
            Some(next) => total = next,
            None => {
                total = u64::MAX;
                truncated = true;
            }
        };

        // 1. Partial first day: [start_mod, 1440)
        if self.day_matches(start_day) {
            add(Some(self.count_day_minutes(start_mod, DAY_MINUTES as u32)));
        }

        // 2. Full intermediate days: (start_day + 1)..end_day
        let full_start = start_day + 1;
        let full_days = end_day - full_start;
        if full_days > 0 {
            let matches_per_day =
                u64::from(self.hours.count_ones()) * u64::from(self.minutes.count_ones());
            let full_cycles = full_days / GREGORIAN_CYCLE_DAYS;
            let rem_days = full_days % GREGORIAN_CYCLE_DAYS;

            if full_cycles > 0 {
                let mut cycle_matching_days = 0u64;
                for offset in 0..GREGORIAN_CYCLE_DAYS {
                    if self.day_matches(full_start + offset) {
                        cycle_matching_days += 1;
                    }
                }
                add((full_cycles as u64)
                    .checked_mul(cycle_matching_days)
                    .and_then(|d| d.checked_mul(matches_per_day)));
            }

            let rem_start = full_start + full_cycles * GREGORIAN_CYCLE_DAYS;
            let mut rem_matching_days = 0u64;
            for offset in 0..rem_days {
                if self.day_matches(rem_start + offset) {
                    rem_matching_days += 1;
                }
            }
            add(rem_matching_days.checked_mul(matches_per_day));
        }

        // 3. Partial last day: [0, end_mod)
        if end_mod > 0 && self.day_matches(end_day) {
            add(Some(self.count_day_minutes(0, end_mod)));
        }

        (total, truncated)
    }

    /// Counts matching minute slots in `[start_mod, end_mod)` within a single matching day.
    fn count_day_minutes(&self, start_mod: u32, end_mod: u32) -> u64 {
        if end_mod <= start_mod {
            return 0;
        }
        let mut count = 0u64;
        let start_hour = start_mod / 60;
        let end_hour = (end_mod - 1) / 60;
        for hour in start_hour..=end_hour {
            if (self.hours & (1u32 << hour)) == 0 {
                continue;
            }
            let m_lo = if hour == start_hour {
                start_mod % 60
            } else {
                0
            };
            let m_hi_excl = if hour == end_hour {
                let rem = end_mod % 60;
                if rem == 0 {
                    60
                } else {
                    rem
                }
            } else {
                60
            };
            if m_lo < m_hi_excl {
                let span_mask = ((1u64 << m_hi_excl) - 1) & !((1u64 << m_lo) - 1);
                count += u64::from((self.minutes & span_mask).count_ones());
            }
        }
        count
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
