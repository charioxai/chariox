use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A hybrid logical clock value: wall milliseconds, a counter for writes in
/// the same millisecond or after a clock that ran ahead, and the replica id
/// of the copy that wrote it. The replica only breaks ties; it names no
/// device. The derived order is (ms, n, r).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stamp {
    pub ms: u64,
    pub n: u64,
    pub r: String,
}

/// Counters stay within the integers a JavaScript copy holds exactly.
const MAX_COUNT: f64 = 9_007_199_254_740_991.0;

/// Read as a JavaScript copy reads it: `1.0` is 1, and an integer past 2^53
/// is first rounded to the nearest double.
pub(crate) fn count(value: &Value) -> Option<u64> {
    let number = value.as_f64()?;
    (number.fract() == 0.0 && (0.0..=MAX_COUNT).contains(&number)).then_some(number as u64)
}

impl Stamp {
    pub(crate) fn parse(value: &Value) -> Option<Stamp> {
        let object = value.as_object().filter(|object| object.len() == 3)?;
        let r = object.get("r")?.as_str()?;
        let replica = r.len() == 16
            && r.bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
        if !replica {
            return None;
        }
        Some(Stamp {
            ms: count(object.get("ms")?)?,
            n: count(object.get("n")?)?,
            r: r.to_owned(),
        })
    }

    pub(crate) fn canonical_json(&self) -> String {
        format!(r#"{{"ms":{},"n":{},"r":"{}"}}"#, self.ms, self.n, self.r)
    }
}

/// The stamp for this copy's next write; it is later than every stamp the
/// clock has issued or observed, even when the wall clock went back.
pub fn next(clock: &Stamp, now_ms: u64) -> Stamp {
    if now_ms > clock.ms {
        Stamp {
            ms: now_ms,
            n: 0,
            r: clock.r.clone(),
        }
    } else {
        Stamp {
            ms: clock.ms,
            n: clock.n + 1,
            r: clock.r.clone(),
        }
    }
}

/// The clock after this copy received a stamp from another copy: later than
/// both, so a write made after seeing a change wins over that change.
pub fn observe(clock: &Stamp, remote: &Stamp, now_ms: u64) -> Stamp {
    let ms = clock.ms.max(remote.ms).max(now_ms);
    let n = if ms == clock.ms && ms == remote.ms {
        clock.n.max(remote.n) + 1
    } else if ms == clock.ms {
        clock.n + 1
    } else if ms == remote.ms {
        remote.n + 1
    } else {
        0
    };
    Stamp {
        ms,
        n,
        r: clock.r.clone(),
    }
}
