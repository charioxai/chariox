// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Red/green regression tests for START_BLOCKERS Draft B (rows 2904, 2906).
//! Each test boots a real `DaemonApp::bootstrap` on disk with damaged or blocked
//! room-terminal or provider-account-registry state and verifies:
//! 1. The kernel starts and serves healthy Rooms.
//! 2. Damaged/blocked files stay untouched byte-for-byte on disk.
//! 3. Provider accounts stay closed while unreadable and recover automatically once repaired.

use std::path::PathBuf;

use crate::account_profile::ProviderAccountProfileRegistry;
use crate::app::{DaemonApp, KernelSessionService};
use crate::config::DaemonConfig;
use crate::room_terminal::TerminalScope;
use crate::session::DEFAULT_LOCAL_USER_ID;
use crate::test_support::TestWorktree;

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

        // Reads and writes must fail closed without touching the unreadable entry on disk.
        let read_err = profiles
            .list_all()
            .expect_err("list_all must fail closed while unreadable");
        assert_plain_notice(&read_err.to_string());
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
