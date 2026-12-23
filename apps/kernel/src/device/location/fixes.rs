use crate::local::{LocationPoint as Point, LocationSource};
use chrono::{NaiveTime, Timelike};

pub(super) fn point(
    lat: f64,
    lon: f64,
    accuracy: Option<f64>,
    time_ms: u64,
    source: LocationSource,
) -> Option<Point> {
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return None;
    }
    Some(Point {
        latitude_e7: (lat * 1e7).round() as i32,
        longitude_e7: (lon * 1e7).round() as i32,
        accuracy_estimated: source == LocationSource::Gps
            && accuracy.is_some_and(|a| a.is_finite() && a > 0.),
        accuracy_m: accuracy
            .filter(|a| a.is_finite() && *a > 0.)
            .map(|a| a.ceil() as u32),
        time_ms,
        source,
    })
}

pub(super) fn meters(a: &Point, b: &Point) -> f64 {
    let radians = |v: i32| (v as f64 / 1e7).to_radians();
    let lat1 = radians(a.latitude_e7);
    let lat2 = radians(b.latitude_e7);
    let dlon = radians(b.longitude_e7) - radians(a.longitude_e7);
    let h =
        ((lat2 - lat1) / 2.).sin().powi(2) + lat1.cos() * lat2.cos() * (dlon / 2.).sin().powi(2);
    12_742_000. * h.clamp(0., 1.).sqrt().asin()
}

pub(super) fn fresh(stamp: u64, now: u64) -> bool {
    now.abs_diff(stamp) <= 15_000
}

// ModemManager reports a UTC clock without a date. Choose the closest day at midnight.
pub(super) fn time(clock: &str, now: u64) -> Option<u64> {
    let t = NaiveTime::parse_from_str(clock, "%H%M%S%.f").ok()?;
    let day = 86_400_000;
    let candidate = now / day * day
        + u64::from(t.num_seconds_from_midnight()) * 1000
        + u64::from(t.nanosecond() / 1_000_000);
    let stamp = [
        candidate.checked_sub(day),
        Some(candidate),
        candidate.checked_add(day),
    ]
    .into_iter()
    .flatten()
    .min_by_key(|s| s.abs_diff(now))?;
    fresh(stamp, now).then_some(stamp)
}
fn degrees(v: &str, hemisphere: &str, positive: &str, negative: &str) -> Option<f64> {
    let v = v.parse::<f64>().ok()?;
    let d = (v / 100.).floor();
    let minutes = v - d * 100.;
    if v < 0. || minutes >= 60. {
        return None;
    }
    let sign = if hemisphere == positive {
        1.
    } else if hemisphere == negative {
        -1.
    } else {
        return None;
    };
    Some(sign * (d + minutes / 60.))
}

pub(super) fn nmea(data: &str, now: u64) -> Option<Point> {
    data.lines()
        .filter_map(|line| {
            let line = line.trim().strip_prefix('$')?;
            let body = if let Some((body, sum)) = line.split_once('*') {
                if u8::from_str_radix(sum, 16).ok()? != body.bytes().fold(0, |v, b| v ^ b) {
                    return None;
                }
                body
            } else {
                line
            };
            let f: Vec<_> = body.split(',').collect();
            if f.len() < 9 || !f[0].ends_with("GGA") || !matches!(f[6], "1" | "2" | "4" | "5") {
                return None;
            }
            // GGA supplies dimensionless horizontal dilution, not a measured error radius.
            let estimate = f[8].parse::<f64>().ok().map(|hdop| hdop * 5.);
            point(
                degrees(f[2], f[3], "N", "S")?,
                degrees(f[4], f[5], "E", "W")?,
                estimate,
                time(f[1], now)?,
                LocationSource::Gps,
            )
        })
        .max_by_key(|p| p.time_ms)
}

pub(super) fn geoclue(data: &str, now: u64) -> Option<Point> {
    let fields = data
        .lines()
        .filter_map(|line| line.split('#').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::parse::<f64>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let [lat, lon, _, accuracy] = fields.as_slice() else {
        return None;
    };
    if !accuracy.is_finite() || *accuracy <= 0. {
        return None;
    }
    point(*lat, *lon, Some(*accuracy), now, LocationSource::GeoClue)
}
