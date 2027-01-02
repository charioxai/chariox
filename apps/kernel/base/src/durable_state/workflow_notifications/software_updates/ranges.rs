// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Advisory ranges, independent of manifest requirements. None means the source
//! did not give enough information to rule out an installed version.
use semver::{Version, VersionReq};
use serde_json::Value;

pub(super) fn affected(entry: &Value, version: &Version) -> Option<bool> {
    let mut known = false;
    if let Some(values) = entry["versions"].as_array() {
        if !values.is_empty() {
            known = true;
            if values.iter().any(|v| {
                v.as_str()
                    .and_then(|s| Version::parse(s).ok())
                    .is_some_and(|v| v.cmp_precedence(version).is_eq())
            }) {
                return Some(true);
            }
        }
    }
    if let Some(range) = entry["range"].as_str() {
        for clause in range.split("||") {
            let clause = clause.trim();
            if clause.is_empty() {
                return None;
            }
            let hit = if let Ok(exact) = Version::parse(clause) {
                exact.cmp_precedence(version).is_eq()
            } else {
                VersionReq::parse(clause).ok()?.matches(version)
            };
            if hit {
                return Some(true);
            }
            known = true;
        }
    }
    for range in entry["ranges"].as_array().into_iter().flatten() {
        if !matches!(range["type"].as_str(), Some("SEMVER" | "ECOSYSTEM")) {
            continue;
        }
        let mut inside = false;
        for event in range["events"].as_array()? {
            if let Some(start) = event["introduced"].as_str() {
                known = true;
                inside |=
                    start == "0" || version.cmp_precedence(&Version::parse(start).ok()?).is_ge();
            } else {
                let end = event
                    .get("fixed")
                    .or_else(|| event.get("limit"))
                    .or_else(|| event.get("last_affected"))?
                    .as_str()?;
                if inside
                    && (end == "*"
                        || match version.cmp_precedence(&Version::parse(end).ok()?) {
                            std::cmp::Ordering::Less => true,
                            std::cmp::Ordering::Equal => event.get("last_affected").is_some(),
                            _ => false,
                        })
                {
                    return Some(true);
                }
                inside = false;
            }
        }
        if inside {
            return Some(true);
        }
    }
    known.then_some(false)
}
