use std::fs;
use std::process::Command;

use chariox_kernel::durable_state::DurableKernelStateStore;
use serde_json::json;

#[test]
fn checks_durable_state_and_reports_the_failing_record_without_writing_home() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("copied-home");
    fs::create_dir(&home).unwrap();
    let database = home.join("state.db");
    fs::write(
        home.join("config.toml"),
        "[state]\npath = \"~/.chariox/state.db\"\n",
    )
    .unwrap();
    let check = || {
        Command::new(env!("CARGO_BIN_EXE_chariox-kernel"))
            .env_clear()
            .env("TMPDIR", root.path())
            .env("CHARIOX_DAEMON_ID", "test-kernel")
            .args(["--check-state", "--home"])
            .arg(&home)
            .output()
            .unwrap()
    };

    let missing = check();
    assert_eq!(missing.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("state.db"));
    assert!(!database.exists());

    let store = DurableKernelStateStore::open(database.clone()).unwrap();
    let before = fs::read(&database).unwrap();
    let healthy = check();
    assert_eq!(
        healthy.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&healthy.stderr)
    );
    assert_eq!(fs::read(&database).unwrap(), before);

    let event = store
        .append_event("session.created", Some("room-1".into()), json!({}))
        .unwrap();
    // Keep the writer open on this quiescent fixture so the failing record
    // remains in SQLite's write-ahead log.
    let before = home_files(&home);
    let failed = check();
    assert_eq!(failed.status.code(), Some(1));
    let error = String::from_utf8_lossy(&failed.stderr);
    for expected in [
        "session.created",
        &event.event_id,
        &format!("sequence {}", event.sequence),
        "Keep the current kernel",
    ] {
        assert!(error.contains(expected), "{error}");
    }
    assert_eq!(home_files(&home), before);
}

#[test]
fn check_state_handles_pre_repair_and_corrupt_worker_prompt_receipts() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("worker-home");
    fs::create_dir(&home).unwrap();
    let database = home.join("state.db");
    fs::write(
        home.join("config.toml"),
        "[state]\npath = \"~/.chariox/state.db\"\n",
    )
    .unwrap();
    let check = || {
        Command::new(env!("CARGO_BIN_EXE_chariox-kernel"))
            .env_clear()
            .env("TMPDIR", root.path())
            .env("CHARIOX_DAEMON_ID", "test-worker")
            .args(["--check-state", "--home"])
            .arg(&home)
            .output()
            .unwrap()
    };

    // Seed a pre-repair store with an L15 bare "rejected" receipt and no repair marker.
    {
        let store = DurableKernelStateStore::open(database.clone()).unwrap();
        store
            .append_event(
                "remote_lease.prompt_admission_receipt",
                Some("leased-agent-1".into()),
                json!({
                    "leased_agent_id": "leased-agent-1",
                    "receipt": {
                        "home_prompt_id": "home-prompt-1",
                        "execution_lease_id": "lease-1",
                        "phase": "rejected",
                    },
                }),
            )
            .unwrap();
        drop(store);
        let conn = rusqlite::Connection::open(&database).unwrap();
        conn.execute(
            "DELETE FROM durable_state_metadata
             WHERE owner_id = 'worker_prompt_receipts'
               AND metadata_key = 'unreasoned_rejection_repair'",
            [],
        )
        .unwrap();
    }

    // Pre-repair store passes --check-state (scratch copy is repaired) without modifying home.
    let before = home_files(&home);
    let pre_repair = check();
    assert_eq!(
        pre_repair.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&pre_repair.stderr)
    );
    assert_eq!(home_files(&home), before);

    // Opening the store repairs it on disk; a subsequent --check-state also passes.
    let repaired = DurableKernelStateStore::open(database.clone()).unwrap();
    let repaired_check = check();
    assert_eq!(
        repaired_check.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&repaired_check.stderr)
    );

    // Once repair is complete, a bare "rejected" receipt appended afterwards fails --check-state.
    let bad_event = repaired
        .append_event(
            "remote_lease.prompt_admission_receipt",
            Some("leased-agent-2".into()),
            json!({
                "leased_agent_id": "leased-agent-2",
                "receipt": {
                    "home_prompt_id": "home-prompt-2",
                    "execution_lease_id": "lease-2",
                    "phase": "rejected",
                },
            }),
        )
        .unwrap();
    let failed = check();
    assert_eq!(failed.status.code(), Some(1));
    let error = String::from_utf8_lossy(&failed.stderr);
    for expected in [
        "remote_lease.prompt_admission_receipt",
        &bad_event.event_id,
        &format!("sequence {}", bad_event.sequence),
        "Keep the current kernel",
    ] {
        assert!(error.contains(expected), "{error}");
    }
}

fn home_files(home: &std::path::Path) -> Vec<(std::ffi::OsString, Vec<u8>)> {
    let mut files = fs::read_dir(home)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (entry.file_name(), fs::read(entry.path()).unwrap())
        })
        .collect::<Vec<_>>();
    files.sort_by(|left, right| left.0.cmp(&right.0));
    files
}
