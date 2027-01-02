// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Red/green regression tests for START_BLOCKERS Draft B (rows 2904, 2906).
//! Each test boots a real `DaemonApp::bootstrap` on disk with damaged or blocked
//! room-terminal or provider-account-registry state and verifies:
//! 1. The kernel starts and serves healthy Rooms.
//! 2. Damaged/blocked files stay untouched byte-for-byte on disk.
//! 3. Provider accounts stay closed while unreadable and recover automatically once repaired.

use std::path::PathBuf;

use crate::account_profile::{
    ProviderAccountProfileRegistry, PROVIDER_ACCOUNTS_CLOSED_NOTICE,
    PROVIDER_ACCOUNTS_UNREADABLE_CODE,
};
use crate::app::{DaemonApp, KernelSessionService};
use crate::config::DaemonConfig;
use crate::room_terminal::{OpenRoomTerminal, TerminalActor, TerminalScope};
use crate::session::DEFAULT_LOCAL_USER_ID;
use crate::test_support::TestWorktree;
use crate::transport::kernel_protocol::map_kernel_error;

fn assert_plain_notice(notice: &str) {
    assert!(!notice.trim().is_empty(), "notice must not be empty");
    for forbidden in [
        "/",
        ".json",
        ".tmp",
        "room-terminals",
        "provider-accounts",
        "TerminalStore",
        "RegistryDocument",
        "ProviderAccountProfileRegistry",
    ] {
        assert!(
            !notice.contains(forbidden),
            "plain user notice must not contain internal token {forbidden:?}: {notice:?}"
        );
    }
}

fn valid_terminal_json(terminal_id: &str, room_id: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "terminal_id": terminal_id,
        "scope": "room",
        "session_id": room_id,
        "title": "saved terminal",
        "program": "sh",
        "working_directory": "/tmp",
        "cols": 80,
        "rows": 24,
        "opened_by": { "kind": "user" },
        "command": null,
        "user_interacted": false,
        "created_at_ms": 100,
        "ended": null,
        "scrollback_text": "hello",
        "screen_text": "hello"
    }))
    .unwrap()
}

fn prepare_kernel_with_room(tag: &str) -> (TestWorktree, DaemonConfig, String, PathBuf, PathBuf) {
    let root = TestWorktree::new(tag);
    let mut config = DaemonConfig::for_tests();
    config.user_config.state.path = Some(root.path().join("kernel/state.db").display().to_string());
    let room_id = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let (session, _) = KernelSessionService::new(&mut app)
            .create_session(root.session_request())
            .unwrap();
        config = app.config.clone();
        session.id().to_owned()
    };
    let terminals_root = config.private_runtime_state_root().join("room-terminals");
    let accounts_path = config.account_profile_registry_path();
    (root, config, room_id, terminals_root, accounts_path)
}

#[test]
fn row2904_quarantine_blocked_does_not_block_start() {
    crate::test_support::isolated_env_test!();
    let (_root, config, room_id, terminals_root, _) =
        prepare_kernel_with_room("r2904-quarantine-blocked");
    std::fs::create_dir_all(&terminals_root).unwrap();
    let good_path = terminals_root.join("term-good.json");
    std::fs::write(&good_path, valid_terminal_json("term-good", &room_id)).unwrap();
    let bad_path = terminals_root.join("term-bad.json");
    let bad_bytes = b"{\"terminal_id\": \"term-bad\", broken";
    std::fs::write(&bad_path, bad_bytes).unwrap();
    let unreadable_blocker = terminals_root.join("unreadable");
    let blocker_bytes = b"regular file blocking unreadable dir";
    std::fs::write(&unreadable_blocker, blocker_bytes).unwrap();

    let app = DaemonApp::bootstrap(config)
        .expect("row 2904: blocked terminal quarantine must not prevent startup");
    assert!(app.sessions.get_session(&room_id).is_ok());
    assert_eq!(
        std::fs::read(&bad_path).unwrap(),
        bad_bytes,
        "unreadable terminal file must stay untouched byte for byte"
    );
    assert_eq!(
        std::fs::read(&unreadable_blocker).unwrap(),
        blocker_bytes,
        "blocking file at unreadable path must stay untouched"
    );
    let notice = app
        .room_terminals()
        .recovery_notice()
        .expect("degraded terminal recovery must expose plain notice");
    assert_plain_notice(notice);
    let listed = app
        .room_terminals()
        .list(TerminalScope::Room(room_id.clone()));
    assert_eq!(
        listed.len(),
        1,
        "healthy sibling terminal must still recover"
    );
    assert_eq!(listed[0].terminal_id, "term-good");

    // Repairing the unreadable file recovers it automatically on next list without restart.
    std::fs::write(&bad_path, valid_terminal_json("term-bad", &room_id)).unwrap();
    let recovered = app
        .room_terminals()
        .list(TerminalScope::Room(room_id.clone()));
    assert_eq!(recovered.len(), 2);
    assert_eq!(app.room_terminals().recovery_notice(), None);
}

#[test]
fn row2904_save_blocked_does_not_block_start() {
    crate::test_support::isolated_env_test!();
    let (_root, config, room_id, terminals_root, _) =
        prepare_kernel_with_room("r2904-save-blocked");
    std::fs::create_dir_all(&terminals_root).unwrap();
    let live_path = terminals_root.join("term-live.json");
    let live_bytes = valid_terminal_json("term-live", &room_id);
    std::fs::write(&live_path, &live_bytes).unwrap();
    let tmp_blocker = terminals_root.join("term-live.json.tmp");
    std::fs::create_dir_all(&tmp_blocker).unwrap();

    let app = DaemonApp::bootstrap(config)
        .expect("row 2904: failed recovery save must not prevent startup");
    assert!(app.sessions.get_session(&room_id).is_ok());
    assert_eq!(
        std::fs::read(&live_path).unwrap(),
        live_bytes,
        "live terminal file must stay untouched when save is blocked"
    );
    assert!(tmp_blocker.is_dir());
    let notice = app
        .room_terminals()
        .recovery_notice()
        .expect("save-blocked terminal must expose plain notice");
    assert_plain_notice(notice);
    assert!(app
        .room_terminals()
        .list(TerminalScope::Room(room_id.clone()))
        .is_empty());

    // Removing the .tmp blocker recovers the terminal automatically without restart.
    std::fs::remove_dir(&tmp_blocker).unwrap();
    let recovered = app
        .room_terminals()
        .list(TerminalScope::Room(room_id.clone()));
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].terminal_id, "term-live");
    assert_eq!(app.room_terminals().recovery_notice(), None);
}

#[test]
fn row2904_file_at_room_terminals_dir_does_not_block_start() {
    crate::test_support::isolated_env_test!();
    let (_root, config, room_id, terminals_root, _) =
        prepare_kernel_with_room("r2904-file-at-root");
    let _ = std::fs::remove_dir_all(&terminals_root);
    if let Some(parent) = terminals_root.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let blocker = b"regular file at room-terminals root";
    std::fs::write(&terminals_root, blocker).unwrap();

    let app = DaemonApp::bootstrap(config)
        .expect("row 2904: regular file at room-terminals must not prevent startup");
    assert!(app.sessions.get_session(&room_id).is_ok());
    assert_eq!(std::fs::read(&terminals_root).unwrap(), blocker);
    let notice = app
        .room_terminals()
        .recovery_notice()
        .expect("file at room-terminals root must expose plain notice");
    assert_plain_notice(notice);

    // Replacing the blocker with a directory containing a saved terminal recovers automatically.
    std::fs::remove_file(&terminals_root).unwrap();
    std::fs::create_dir_all(&terminals_root).unwrap();
    std::fs::write(
        terminals_root.join("term-restored.json"),
        valid_terminal_json("term-restored", &room_id),
    )
    .unwrap();
    let recovered = app
        .room_terminals()
        .list(TerminalScope::Room(room_id.clone()));
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].terminal_id, "term-restored");
    assert_eq!(app.room_terminals().recovery_notice(), None);
}

#[test]
fn row2906_unreadable_or_newer_account_profile_registry_does_not_block_start() {
    crate::test_support::isolated_env_test!();
    #[derive(Clone, Copy)]
    enum Damage<'a> {
        Bytes(&'a [u8]),
        Folder,
        #[cfg(unix)]
        DanglingSymlink,
    }
    let cases: &[(&str, Damage<'_>)] = &[
        ("r2906-damaged", Damage::Bytes(b"not valid json at all")),
        ("r2906-empty", Damage::Bytes(b"")),
        (
            "r2906-truncated",
            Damage::Bytes(b"{\"version\": 1, \"profiles\": ["),
        ),
        (
            "r2906-newer-version",
            Damage::Bytes(br#"{"version": 999, "profiles": []}"#),
        ),
        ("r2906-folder", Damage::Folder),
        #[cfg(unix)]
        ("r2906-dangling-link", Damage::DanglingSymlink),
    ];

    for &(tag, damage) in cases {
        let (root, config, room_id, _, accounts_path) = prepare_kernel_with_room(tag);
        // Seed a valid backup file first so we can test automatic recovery after repair.
        let backup_path = root.path().join("healthy-provider-accounts.json");
        {
            let seed = ProviderAccountProfileRegistry::open(&backup_path).unwrap();
            seed.migrate_effective_defaults(DEFAULT_LOCAL_USER_ID, root.path())
                .unwrap();
        }
        let _ = std::fs::remove_file(&accounts_path);
        let _ = std::fs::remove_dir_all(&accounts_path);
        match damage {
            Damage::Bytes(bytes) => std::fs::write(&accounts_path, bytes).unwrap(),
            Damage::Folder => std::fs::create_dir_all(&accounts_path).unwrap(),
            #[cfg(unix)]
            Damage::DanglingSymlink => {
                std::os::unix::fs::symlink(root.path().join("missing-target.json"), &accounts_path)
                    .unwrap();
            }
        }

        let app = DaemonApp::bootstrap(config).unwrap_or_else(|err| {
            panic!("row 2906 ({tag}): unreadable account registry must not block start: {err}")
        });
        assert!(app.sessions.get_session(&room_id).is_ok());

        let profiles = app.provider_account_profiles();
        assert!(
            profiles.is_unreadable(),
            "row 2906 ({tag}): must fail closed"
        );
        let notice = profiles
            .unreadable_notice()
            .expect("unreadable provider accounts must expose plain notice");
        assert_plain_notice(notice);

        // Reads and writes must fail closed without touching the unreadable entry on disk,
        // and carry the bare sentence without any transport wrapper.
        let read_err = profiles
            .list_all()
            .expect_err("list_all must fail closed while unreadable");
        assert_eq!(read_err.to_string(), PROVIDER_ACCOUNTS_CLOSED_NOTICE);
        let wire = map_kernel_error(&read_err);
        assert_eq!(wire.code, PROVIDER_ACCOUNTS_UNREADABLE_CODE);
        assert_eq!(wire.message, PROVIDER_ACCOUNTS_CLOSED_NOTICE);
        assert!(
            profiles
                .migrate_effective_defaults(DEFAULT_LOCAL_USER_ID, root.path())
                .is_err(),
            "writes must fail closed while unreadable"
        );
        match damage {
            Damage::Bytes(bytes) => assert_eq!(
                std::fs::read(&accounts_path).unwrap(),
                bytes,
                "row 2906 ({tag}): registry file must stay untouched byte for byte"
            ),
            Damage::Folder => assert!(accounts_path.is_dir()),
            #[cfg(unix)]
            Damage::DanglingSymlink => assert!(
                std::fs::symlink_metadata(&accounts_path)
                    .unwrap()
                    .file_type()
                    .is_symlink(),
                "dangling symlink must remain untouched"
            ),
        }

        // Restoring a valid registry recovers automatically on next access without restart.
        match damage {
            Damage::Folder => std::fs::remove_dir_all(&accounts_path).unwrap(),
            _ => std::fs::remove_file(&accounts_path).unwrap(),
        }
        std::fs::copy(&backup_path, &accounts_path).unwrap();
        let recovered = profiles.list_all().unwrap_or_else(|err| {
            panic!("row 2906 ({tag}): accounts must recover automatically after repair: {err}")
        });
        assert!(!profiles.is_unreadable());
        assert_eq!(profiles.unreadable_notice(), None);
        assert!(
            !recovered.is_empty(),
            "row 2906 ({tag}): recovered registry must serve profiles"
        );
    }
}

#[tokio::test]
async fn row2904_unchanged_damaged_file_throttles_rescans_and_preserves_open_close() {
    crate::test_support::isolated_env_test!();
    let (root, config, room_id, terminals_root, _) =
        prepare_kernel_with_room("r2904-throttle-open-close");
    std::fs::create_dir_all(&terminals_root).unwrap();
    let good_path = terminals_root.join("term-good.json");
    std::fs::write(&good_path, valid_terminal_json("term-good", &room_id)).unwrap();
    let bad_path = terminals_root.join("term-bad.json");
    std::fs::write(&bad_path, b"{\"terminal_id\": \"term-bad\", broken").unwrap();

    let app = DaemonApp::bootstrap(config).unwrap();
    let terminals = app.room_terminals();
    assert_eq!(terminals.recovery_scan_count(), 1);

    // Repeated list calls while the damaged file is untouched must not re-scan the folder.
    for _ in 0..5 {
        let listed = terminals.list(TerminalScope::Room(room_id.clone()));
        assert_eq!(listed.len(), 1);
    }
    assert_eq!(
        terminals.recovery_scan_count(),
        1,
        "unchanged damaged folder must not re-scan on every list"
    );

    // Opening a live terminal and closing an existing terminal while recovery is pending
    // must keep the live terminal running and prevent the closed terminal from coming back.
    let opened = terminals
        .open(OpenRoomTerminal {
            scope: TerminalScope::Room(room_id.clone()),
            working_directory: root.path().to_path_buf(),
            cols: 80,
            rows: 24,
            title: Some("live-during-degraded".into()),
            opened_by: TerminalActor::User,
            command: Some(vec!["/bin/sh".into(), "-c".into(), "sleep 30".into()]),
            stdin: None,
            project_environment: Default::default(),
        })
        .unwrap();
    terminals
        .close(
            TerminalScope::Room(room_id.clone()),
            "term-good",
            &TerminalActor::User,
        )
        .unwrap();

    // Repairing the damaged file triggers immediate recovery without disturbing opened/closed.
    let scans_before_repair = terminals.recovery_scan_count();
    std::fs::write(&bad_path, valid_terminal_json("term-bad", &room_id)).unwrap();
    let after = terminals.list(TerminalScope::Room(room_id.clone()));
    assert_eq!(terminals.recovery_scan_count(), scans_before_repair + 1);
    assert_eq!(terminals.recovery_notice(), None);
    assert!(
        after.iter().all(|t| t.terminal_id != "term-good"),
        "closed terminal must not return on recovery"
    );
    let live = after
        .iter()
        .find(|t| t.terminal_id == opened.terminal_id)
        .expect("opened terminal must stay present");
    assert_eq!(
        live.status,
        crate::room_terminal::RoomTerminalStatus::Running,
        "live terminal must not be marked ended"
    );
    assert!(
        after.iter().any(|t| t.terminal_id == "term-bad"),
        "repaired terminal must recover"
    );
    let _ = terminals.close(
        TerminalScope::Room(room_id),
        &opened.terminal_id,
        &TerminalActor::User,
    );
}

#[test]
fn row2904_ended_room_terminals_stay_gone_across_recovery_retries() {
    crate::test_support::isolated_env_test!();
    let (root, mut config, room_ended, terminals_root, _) =
        prepare_kernel_with_room("r2904-ended-room-recovery");
    let room_other = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let (session, _) = KernelSessionService::new(&mut app)
            .create_session(root.session_request())
            .unwrap();
        config = app.config.clone();
        session.id().to_owned()
    };

    std::fs::create_dir_all(&terminals_root).unwrap();
    let ended_good_path = terminals_root.join("term-ended-good.json");
    let ended_bad_path = terminals_root.join("term-ended-bad.json");
    let other_bad_path = terminals_root.join("term-other-bad.json");
    std::fs::write(
        &ended_good_path,
        valid_terminal_json("term-ended-good", &room_ended),
    )
    .unwrap();
    std::fs::write(
        &ended_bad_path,
        b"{\"terminal_id\": \"term-ended-bad\", brok",
    )
    .unwrap();
    std::fs::write(
        &other_bad_path,
        b"{\"terminal_id\": \"term-other-bad\", brok",
    )
    .unwrap();

    let app = DaemonApp::bootstrap(config).unwrap();
    let terminals = app.room_terminals();
    assert!(terminals.recovery_notice().is_some());
    assert_eq!(
        terminals
            .list(TerminalScope::Room(room_ended.clone()))
            .len(),
        1
    );
    assert!(terminals
        .list(TerminalScope::Room(room_other.clone()))
        .is_empty());

    // (1) End `room_ended` while recovery is pending, and simulate the race window
    // where its record is still on disk when a retry runs before `store.remove`.
    terminals.end_scope(TerminalScope::Room(room_ended.clone()));
    assert!(
        !ended_good_path.exists(),
        "end_scope must remove the ended Room's terminal file from disk"
    );
    std::fs::write(
        &ended_good_path,
        valid_terminal_json("term-ended-good", &room_ended),
    )
    .unwrap();

    // (2) Make `room_ended`'s previously unreadable file readable after the Room ended.
    std::fs::write(
        &ended_bad_path,
        valid_terminal_json("term-ended-bad", &room_ended),
    )
    .unwrap();
    // (3) Make `room_other`'s previously unreadable file readable; this one must recover.
    std::fs::write(
        &other_bad_path,
        valid_terminal_json("term-other-bad", &room_other),
    )
    .unwrap();

    let other_listed = terminals.list(TerminalScope::Room(room_other.clone()));
    assert_eq!(
        other_listed.len(),
        1,
        "another Room's repaired terminal must still recover"
    );
    assert_eq!(other_listed[0].terminal_id, "term-other-bad");
    assert!(
        terminals
            .list(TerminalScope::Room(room_ended.clone()))
            .is_empty(),
        "ended Room's terminals must stay gone after recovery retries"
    );
    assert!(
        !ended_good_path.exists(),
        "ended Room's racing terminal file must be removed from disk"
    );
    assert!(
        !ended_bad_path.exists(),
        "ended Room's newly readable terminal file must be removed from disk"
    );
    assert_eq!(terminals.recovery_notice(), None);
}

#[tokio::test]
async fn row2904_reopened_room_new_terminal_survives_recovery_retries_and_restart() {
    crate::test_support::isolated_env_test!();
    let (root, config, room_id, terminals_root, _) =
        prepare_kernel_with_room("r2904-reopened-room-recovery");
    std::fs::create_dir_all(&terminals_root).unwrap();
    let old_bad_path = terminals_root.join("term-old-bad.json");
    let keep_bad_path = terminals_root.join("term-keep-bad.json");
    std::fs::write(&old_bad_path, b"{\"terminal_id\": \"term-old-bad\", brok").unwrap();
    std::fs::write(&keep_bad_path, b"{\"terminal_id\": \"term-keep-bad\", brok").unwrap();

    let reopened_id = {
        let app = DaemonApp::bootstrap(config.clone()).unwrap();
        let terminals = app.room_terminals();
        assert!(terminals.recovery_notice().is_some());

        // End the Room while recovery is pending, then reopen the same scope with a new terminal.
        terminals.end_scope(TerminalScope::Room(room_id.clone()));
        let opened = terminals
            .open(OpenRoomTerminal {
                scope: TerminalScope::Room(room_id.clone()),
                working_directory: root.path().to_path_buf(),
                cols: 80,
                rows: 24,
                title: Some("after-reopen".into()),
                opened_by: TerminalActor::User,
                command: Some(vec!["/bin/sh".into(), "-c".into(), "sleep 30".into()]),
                stdin: None,
                project_environment: Default::default(),
            })
            .unwrap();
        let new_file = terminals_root.join(format!("{}.json", opened.terminal_id));
        assert!(new_file.exists(), "new terminal file must be saved on disk");

        // Retry 1: old unreadable file of the ended Room becomes readable; it must be removed,
        // while `keep_bad_path` keeps recovery pending and the new terminal's file stays intact.
        std::fs::write(&old_bad_path, valid_terminal_json("term-old-bad", &room_id)).unwrap();
        let after_first = terminals.list(TerminalScope::Room(room_id.clone()));
        assert_eq!(after_first.len(), 1);
        assert_eq!(after_first[0].terminal_id, opened.terminal_id);
        assert!(
            !old_bad_path.exists(),
            "old ended-Room file must be removed"
        );
        assert!(
            new_file.exists(),
            "new terminal file in reopened Room must stay on disk after first retry"
        );

        // Retry 2: remove the remaining damaged file to trigger a second recovery scan.
        std::fs::remove_file(&keep_bad_path).unwrap();
        let after_second = terminals.list(TerminalScope::Room(room_id.clone()));
        assert_eq!(after_second.len(), 1);
        assert_eq!(after_second[0].terminal_id, opened.terminal_id);
        assert!(
            new_file.exists(),
            "new terminal file in reopened Room must stay on disk after second retry"
        );
        assert_eq!(terminals.recovery_notice(), None);
        opened.terminal_id
    };

    // After a restart, the new terminal survives and the old one stays gone.
    let app_restarted = DaemonApp::bootstrap(config).unwrap();
    let listed = app_restarted
        .room_terminals()
        .list(TerminalScope::Room(room_id));
    assert_eq!(
        listed.len(),
        1,
        "reopened Room's new terminal must survive restart"
    );
    assert_eq!(listed[0].terminal_id, reopened_id);
}

#[test]
fn row2906_deferred_recovery_catches_up_removals_and_defaults() {
    crate::test_support::isolated_env_test!();
    let (root, config, _, _, accounts_path) = prepare_kernel_with_room("r2906-deferred-steps");
    let backup_path = root.path().join("seed-accounts.json");
    let seed_doc = serde_json::json!({
        "version": 1,
        "profiles": [],
        "pending_account_removals": [{
            "owner": DEFAULT_LOCAL_USER_ID,
            "provider": "codex",
            "profile_id": "removed-1",
            "folder": null,
            "descriptor": null
        }]
    });
    std::fs::write(&backup_path, serde_json::to_vec(&seed_doc).unwrap()).unwrap();
    std::fs::write(&accounts_path, b"corrupt json").unwrap();

    let app = DaemonApp::bootstrap(config).unwrap();
    let profiles = app.provider_account_profiles();
    assert!(profiles.is_unreadable());

    // Restoring the file runs deferred pending removals + publication + default migration.
    std::fs::copy(&backup_path, &accounts_path).unwrap();
    let listed = profiles.list(DEFAULT_LOCAL_USER_ID, None).unwrap();
    assert!(!profiles.is_unreadable());
    let persisted: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&accounts_path).unwrap()).unwrap();
    let remaining_removals = persisted
        .get("pending_account_removals")
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len);
    assert_eq!(
        remaining_removals, 0,
        "deferred recovery must finish pending account removals"
    );
    assert!(
        !listed.is_empty(),
        "deferred recovery must run default migration"
    );
}

#[test]
fn row2906_valid_file_with_failed_reconciliation_save_stays_open() {
    crate::test_support::isolated_env_test!();
    let root = TestWorktree::new("r2906-save-failed-open");
    let dir = root.path().join("accounts");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("provider-accounts.json");
    // Valid registry whose automatic label migration tries to save back to disk during open.
    let seed = ProviderAccountProfileRegistry::open(&path).unwrap();
    seed.migrate_effective_defaults(DEFAULT_LOCAL_USER_ID, root.path())
        .unwrap();
    let mut raw: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    if let Some(first) = raw["profiles"].as_array_mut().and_then(|a| a.first_mut()) {
        first["public"]["label"] = serde_json::json!("Default");
    }
    std::fs::write(&path, serde_json::to_vec(&raw).unwrap()).unwrap();

    // Inject a post-read save failure during open reconciliation (as on a full disk).
    crate::account_profile::fail_next_registry_parent_sync();
    let registry = ProviderAccountProfileRegistry::open_or_closed(&path);

    assert!(
        !registry.is_unreadable(),
        "a readable file whose post-read save failed must not report unreadable"
    );
    assert_eq!(registry.unreadable_notice(), None);
    assert!(!registry.list_all().unwrap().is_empty());
}
