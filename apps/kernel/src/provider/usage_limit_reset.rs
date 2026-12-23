//! When the provider says a usage limit lifts: the time in its own words, such as
//! `resets 4pm (UTC)`, `resets Oct 28, 9pm (UTC)` or `resets 3:50am (Europe/Madrid)`, or how long
//! until then, such as Antigravity's `Resets in 99h48m43s.` or `Your quota will reset after 4h32m.`

use chrono::{Datelike, TimeZone};

/// The instant the limit named in `text` lifts, or `None` when the text names none the kernel
/// can read. A time without a date is the next such time after `now_ms`; a time without a
/// zone is ambiguous: callers use the account meter's absolute reset time instead.
pub(crate) fn usage_limit_reset_at_ms(text: &str, now_ms: u64) -> Option<u64> {
    let lowered = text.to_ascii_lowercase();
    if let Some(duration) = relative_reset_duration_ms(&lowered) {
        return now_ms.checked_add(duration);
    }
    let start = lowered.find("resets ")? + "resets ".len();
    let words = text[start..].split_whitespace().collect::<Vec<_>>();
    let (date, rest) = match words.as_slice() {
        [month, day, rest @ ..] if month_number(month).is_some() => {
            let day = day.trim_end_matches(',').parse::<u32>().ok()?;
            (Some((month_number(month)?, day)), rest)
        }
        rest => (None, rest),
    };
    let (hour, minute) = clock_time(rest.first()?)?;
    let zone = rest
        .get(1)
        .map(|zone| zone.trim_matches(['(', ')', '.', ',', ';']));
    match zone {
        Some(zone) if !zone.is_empty() => {
            let zone = zone.parse::<chrono_tz::Tz>().ok()?;
            instant_in(&zone, date, hour, minute, now_ms)
        }
        _ => None,
    }
}

/// Reads `resets in <duration>`, `reset in <duration>`, `resets after <duration>`, or
/// `reset after <duration>`, allowing compact (`99h48m43s`) or space-separated (`2h 15m 30s`) units.
fn relative_reset_duration_ms(lowered: &str) -> Option<u64> {
    const PREFIXES: [&str; 4] = ["resets in ", "reset in ", "resets after ", "reset after "];
    let mut matches = Vec::new();
    for prefix in PREFIXES {
        let mut search_from = 0;
        while let Some(offset) = lowered[search_from..].find(prefix) {
            let tail_start = search_from + offset + prefix.len();
            matches.push((search_from + offset, &lowered[tail_start..]));
            search_from = tail_start;
        }
    }
    matches.sort_by_key(|(at, _)| *at);
    for (_, rest) in matches {
        let mut words = rest.split_whitespace();
        let Some(first) = words.next() else {
            continue;
        };
        let mut candidate = first.trim_end_matches(['.', ',', ';']).to_owned();
        if !first.ends_with(['.', ',', ';']) {
            for word in words {
                let trimmed = word.trim_end_matches(['.', ',', ';']);
                if !is_duration_token(trimmed) {
                    break;
                }
                candidate.push_str(trimmed);
                if word.ends_with(['.', ',', ';']) {
                    break;
                }
            }
        }
        if let Some(ms) = duration_ms(&candidate) {
            return Some(ms);
        }
    }
    None
}

fn is_duration_token(word: &str) -> bool {
    !word.is_empty()
        && word
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'd' | b'h' | b'm' | b's'))
        && word.bytes().any(|b| b.is_ascii_digit())
        && word.bytes().any(|b| matches!(b, b'd' | b'h' | b'm' | b's'))
}

fn month_number(word: &str) -> Option<u32> {
    let months = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let word = word.to_ascii_lowercase();
    months
        .iter()
        .position(|month| word.starts_with(month))
        .map(|index| index as u32 + 1)
}

/// `99h48m43s`, `2d3h`, `45m`: days, hours, minutes and seconds, each at most once and in that order.
fn duration_ms(word: &str) -> Option<u64> {
    let mut rest = word.trim_end_matches(['.', ',']).to_ascii_lowercase();
    let mut total = 0u64;
    for (unit, ms) in [
        ('d', 86_400_000u64),
        ('h', 3_600_000),
        ('m', 60_000),
        ('s', 1_000),
    ] {
        if let Some((count, after)) = rest.split_once(unit) {
            if count.is_empty() || !count.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            total = total.checked_add(count.parse::<u64>().ok()?.checked_mul(ms)?)?;
            rest = after.to_owned();
        }
    }
    (rest.is_empty() && total > 0).then_some(total)
}

/// `4pm`, `3:50am`, `12am`.
fn clock_time(word: &str) -> Option<(u32, u32)> {
    let word = word.to_ascii_lowercase();
    let (digits, pm) = if let Some(digits) = word.strip_suffix("pm") {
        (digits, true)
    } else {
        (word.strip_suffix("am")?, false)
    };
    let (hour, minute) = match digits.split_once(':') {
        Some((hour, minute)) => (hour.parse::<u32>().ok()?, minute.parse::<u32>().ok()?),
        None => (digits.parse::<u32>().ok()?, 0),
    };
    if !(1..=12).contains(&hour) || minute > 59 {
        return None;
    }
    Some(((hour % 12) + if pm { 12 } else { 0 }, minute))
}

fn instant_in<Tz: TimeZone>(
    zone: &Tz,
    date: Option<(u32, u32)>,
    hour: u32,
    minute: u32,
    now_ms: u64,
) -> Option<u64> {
    let now = zone
        .timestamp_millis_opt(i64::try_from(now_ms).ok()?)
        .single()?;
    let at = |year: i32, month: u32, day: u32| {
        zone.with_ymd_and_hms(year, month, day, hour, minute, 0)
            .earliest()
            .and_then(|at| u64::try_from(at.timestamp_millis()).ok())
    };
    match date {
        Some((month, day)) => {
            let this_year = at(now.year(), month, day)?;
            // A date months in the past is next year's.
            if this_year + 24 * 3_600_000 < now_ms {
                at(now.year() + 1, month, day)
            } else {
                Some(this_year)
            }
        }
        None => {
            let today = at(now.year(), now.month(), now.day())?;
            if today > now_ms {
                Some(today)
            } else {
                let tomorrow = now.date_naive().succ_opt()?;
                at(tomorrow.year(), tomorrow.month(), tomorrow.day())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2026-11-15 14:59:00 UTC, when the weekly limit stopped two lanes.
    const NOW: u64 = 1_794_754_740_000;

    fn utc(text: &str) -> Option<u64> {
        usage_limit_reset_at_ms(text, NOW)
    }

    #[test]
    fn a_time_with_or_without_a_named_zone_is_read() {
        {
            // A time with a zone is the next such time.
            // 16:00 UTC the same day.
            assert_eq!(
                utc("You've hit your weekly limit \u{b7} resets 4pm (UTC)"),
                Some(1_794_758_400_000)
            );
            // 02:00 UTC is tomorrow.
            assert_eq!(
                utc("You've hit your session limit \u{b7} resets 2am (UTC)"),
                Some(1_794_794_400_000)
            );
        }
        {
            // A named zone and minutes are read.
            // 3:50am Madrid (UTC+1) is 02:50 UTC.
            assert_eq!(
                utc("limit \u{b7} resets 3:50am (Europe/Madrid)"),
                Some(1_794_797_400_000)
            );
        }
    }

    #[test]
    fn a_duration_names_the_reset_from_now() {
        // Row 1222: the official agy ACP's quota reply.
        assert_eq!(
            utc("\u{26a0} Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 99h48m43s."),
            Some(NOW + ((99 * 60 + 48) * 60 + 43) * 1_000)
        );
        assert_eq!(
            utc("limit reached, resets in 2d3h"),
            Some(NOW + 51 * 3_600_000)
        );
        assert_eq!(utc("resets in 45m"), Some(NOW + 45 * 60_000));
        assert_eq!(
            utc("You have exhausted your capacity on this model. Your quota will reset after 4h32m."),
            Some(NOW + (4 * 60 + 32) * 60_000)
        );
        assert_eq!(
            utc("Individual quota reached. Resets in 2h 15m 30s. Try another account."),
            Some(NOW + ((2 * 60 + 15) * 60 + 30) * 1_000)
        );
        assert_eq!(
            utc("Quota limit hit; reset in 1d 2h."),
            Some(NOW + 26 * 3_600_000)
        );
        assert_eq!(
            utc("Click reset in settings or wait. Resets in 4h32m."),
            Some(NOW + (4 * 60 + 32) * 60_000)
        );
        for unreadable in [
            "resets in soon",
            "resets in 3x",
            "resets in h",
            "resets in 0s",
            "resets in 3m2h",
            "reset after 3m 2h",
            "reset after 0s",
        ] {
            assert_eq!(utc(unreadable), None, "{unreadable}");
        }
    }

    #[test]
    fn a_date_names_the_day() {
        // Oct 28 is nearly a year back: next year's.
        let at = utc("You've hit your weekly limit \u{b7} resets Oct 28, 9pm (UTC)").unwrap();
        assert!(at > NOW + 300 * 24 * 3_600_000);
        let near = utc("limit \u{b7} resets Nov 20, 9pm (UTC)").unwrap();
        assert_eq!(near, 1_795_208_400_000);
    }

    #[test]
    fn a_text_without_a_readable_time_names_none() {
        assert_eq!(utc("You've hit your usage limit"), None);
        assert_eq!(utc("resets soon (UTC)"), None);
        assert_eq!(utc("resets 4pm (Not/AZone)"), None);
        assert_eq!(utc("resets 13pm (UTC)"), None);
        assert_eq!(utc("resets 4pm"), None);
        assert_eq!(utc("try again at 3:06 PM"), None);
    }
}
