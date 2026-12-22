//! ringd and Settings share one file. Only a missing file is a first run.
use super::{failure, DaemonError, RingerState};
use serde_json::{Map, Value};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

/// What ringd rings at while nobody has set a level. Settings must show the same.
const DEFAULT_PERCENT: u8 = 15;

pub(super) fn unavailable(error: impl std::fmt::Display) -> DaemonError {
    failure(
        "sound_unavailable",
        format!("Cannot access ringer settings. Check call-volume.json and try again. {error}"),
    )
}

fn load(path: &Path) -> io::Result<Map<String, Value>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(error) => return Err(error),
    };
    let map: Map<String, Value> = serde_json::from_slice(&bytes)?;
    for key in ["earpiece", "speaker", "ringer"] {
        if map
            .get(key)
            .is_some_and(|v| v.as_u64().is_none_or(|n| n > 100))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Invalid {key} volume"),
            ));
        }
    }
    if map.get("ringer_muted").is_some_and(|v| !v.is_boolean()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid ringer mute setting",
        ));
    }
    Ok(map)
}

pub(super) fn read(path: &Path) -> io::Result<RingerState> {
    let map = load(path)?;
    Ok(RingerState {
        volume_percent: map
            .get("ringer")
            .and_then(Value::as_u64)
            .map_or(DEFAULT_PERCENT, |n| n as u8),
        muted: map
            .get("ringer_muted")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

pub(super) fn write(path: &Path, percent: Option<u8>, muted: Option<bool>) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("Missing ringer settings directory"))?;
    fs::create_dir_all(parent)?;
    // The data file changes inode on rename. Use the same stable sibling and
    // exclusive flock as chariox-ringd, including the read inside the lock.
    let lock = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path.with_extension("json.lock"))?;
    fs2::FileExt::lock_exclusive(&lock)?;
    let mut map = load(path)?;
    if let Some(percent) = percent {
        map.insert("ringer".into(), percent.into());
    }
    if let Some(muted) = muted {
        map.insert("ringer_muted".into(), muted.into());
    }
    let mut next = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(&mut next, &map)?;
    next.write_all(b"\n")?;
    next.persist(path)?;
    Ok(())
}
