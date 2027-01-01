// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Public files have the same names for every subscriber. Only completed hours
//! advance the cursor. The current warnings file may grow during that hour.
use flate2::bufread::GzDecoder;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::Read;

#[cfg(test)]
mod tests;

const HISTORY_HOURS: usize = 7 * 24;
pub const MAX_INDEX_BYTES: usize = 64 * 1024;
pub const MAX_DOWNLOAD_BYTES: usize = 16 * 1024 * 1024;
const MAX_PLAIN_BYTES: usize = 64 * 1024 * 1024;

#[derive(Deserialize)]
struct Index {
    hours: Vec<Descriptor>,
    warnings: Descriptor,
}

#[derive(Deserialize)]
struct Descriptor {
    hour: u64,
    count: usize,
    sha256: String,
}

pub struct ArchiveFile {
    descriptor: Descriptor,
    warnings_only: bool,
}

impl Descriptor {
    fn validate(&self) -> Result<(), String> {
        if self.sha256.len() != 64
            || !self
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("Invalid Software updates file checksum".into());
        }
        Ok(())
    }
}

/// Reject incomplete coverage before scheduling any downloads. A missed hour
/// must stay visible even when the most recent file is available.
pub fn catch_up(index: &[u8], next_hour: u64) -> Result<Vec<ArchiveFile>, String> {
    if index.len() > MAX_INDEX_BYTES {
        return Err("Software updates index exceeds the size limit".into());
    }
    let Index { hours, warnings } = serde_json::from_slice(index)
        .map_err(|e| format!("Invalid Software updates index: {e}"))?;
    warnings.validate()?;
    if warnings.hour > crate::session::unix_epoch_ms() / 3_600_000 {
        return Err("Software updates index is ahead of this machine’s clock".into());
    }
    if warnings.hour < next_hour {
        return Err("Software updates index is out of date. Retry shortly.".into());
    }
    if hours.len() > HISTORY_HOURS {
        return Err("Software updates index exceeds the seven-day history".into());
    }
    let first = warnings
        .hour
        .checked_sub(hours.len() as u64)
        .ok_or("Invalid Software updates history")?;
    // A missing prefix outside the retention window is recoverable. The
    // reader reports this loss before advancing each affected project.
    if first > next_hour && warnings.hour - next_hour <= HISTORY_HOURS as u64 {
        return Err("Software updates history is incomplete. Check for missed warnings.".into());
    }
    let mut plan = Vec::new();
    for (offset, descriptor) in hours.into_iter().enumerate() {
        descriptor.validate()?;
        if descriptor.hour != first + offset as u64 {
            return Err("Software updates history contains a gap or duplicate hour".into());
        }
        if descriptor.hour >= next_hour {
            plan.push(ArchiveFile {
                descriptor,
                warnings_only: false,
            });
        }
    }
    plan.push(ArchiveFile {
        descriptor: warnings,
        warnings_only: true,
    });
    Ok(plan)
}

impl ArchiveFile {
    pub fn hour(&self) -> u64 {
        self.descriptor.hour
    }

    pub fn checksum(&self) -> &str {
        &self.descriptor.sha256
    }

    pub fn name(&self) -> String {
        let hour = self.descriptor.hour;
        if self.warnings_only {
            format!("warnings-{hour}-{}.gz", self.descriptor.sha256)
        } else {
            format!("{hour}.gz")
        }
    }

    pub fn completed_hour(&self) -> Option<u64> {
        (!self.warnings_only).then_some(self.descriptor.hour)
    }

    /// Check the entire file before making even its first item available.
    pub fn decode(&self, bytes: &[u8]) -> Result<Vec<Value>, String> {
        if bytes.len() > MAX_DOWNLOAD_BYTES {
            return Err("Software updates download exceeds the size limit".into());
        }
        let mut decoder = GzDecoder::new(bytes);
        let mut plain = Vec::new();
        decoder
            .by_ref()
            .take(MAX_PLAIN_BYTES as u64 + 1)
            .read_to_end(&mut plain)
            .map_err(|e| format!("Cannot unpack Software updates: {e}"))?;
        if plain.len() > MAX_PLAIN_BYTES || !decoder.into_inner().is_empty() {
            return Err("Unexpected size or trailing data in Software updates".into());
        }
        if format!("{:x}", Sha256::digest(&plain)) != self.descriptor.sha256
            || plain.iter().filter(|b| **b == b'\n').count() != self.descriptor.count
            || (!plain.is_empty() && !plain.ends_with(b"\n"))
        {
            return Err("Software updates file does not match the index".into());
        }
        plain
            .split_inclusive(|b| *b == b'\n')
            .map(|line| {
                let item: Value = serde_json::from_slice(line)
                    .map_err(|e| format!("Invalid Software updates item: {e}"))?;
                let valid_kind = item["kind"] == "advisory"
                    || (!self.warnings_only && item["kind"] == "release");
                if !valid_kind
                    || ["occurrence_id", "revision"]
                        .iter()
                        .any(|key| item[*key].as_str().is_none_or(str::is_empty))
                {
                    return Err("Missing identity or unexpected Software updates item".into());
                }
                Ok(item)
            })
            .collect()
    }
}
