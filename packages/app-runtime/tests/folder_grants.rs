#![cfg(unix)]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use chariox_app_runtime::folder_grants::{
    CreateFolderGrant, FolderAccessMode, FolderEntryKind, FolderGrantError, FolderGrantStatus,
    FolderGrantStore, FolderQuotas,
};

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("chariox-fg-{prefix}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(fs::canonicalize(&dir).expect("canonicalize temp dir"))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn folder_grants_persist_across_sqlite_reopen_and_hide_host_paths() {
    let tmp = TempDir::new("persist");
    let db_path = tmp.path().join("grants.sqlite");
    let workspace = tmp.path().join("notes");
    fs::create_dir_all(&workspace).unwrap();
    fs::write(workspace.join("hello.md"), b"# Hello").unwrap();

    let grant_id = {
        let store = FolderGrantStore::open(&db_path).unwrap();
        let rec = store
            .create_grant(CreateFolderGrant {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-docs".to_string(),
                label: "My Notes".to_string(),
                root_path: workspace.clone(),
                access_mode: FolderAccessMode::ReadWrite,
            })
            .unwrap();
        assert!(rec.grant_id.starts_with("fg_"));
        assert_eq!(rec.status, FolderGrantStatus::Active);
        assert_eq!(rec.access_mode, FolderAccessMode::ReadWrite);
        assert!(rec.inode > 0);
        rec.grant_id
    };

    // Reopen fresh SQLite connection to prove durability.
    let reopened = FolderGrantStore::open(&db_path).unwrap();
    let summaries = reopened
        .list_summaries_for_installation("owner-1", "inst-docs")
        .unwrap();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].grant_id, grant_id);
    assert_eq!(summaries[0].label, "My Notes");
    assert_eq!(summaries[0].access_mode, FolderAccessMode::ReadWrite);
    assert_eq!(summaries[0].status, FolderGrantStatus::Active);

    // Opaque summary JSON MUST NEVER contain raw host path or inode/device fields.
    let json = serde_json::to_string(&summaries[0]).unwrap();
    assert!(
        !json.contains(&workspace.to_string_lossy().to_string()),
        "summary leaked host path: {json}"
    );
    assert!(!json.contains("rootPath") && !json.contains("root_path"));
    assert!(!json.contains("inode") && !json.contains("device"));

    // Cross-owner and cross-installation lookups fail with GRANT_NOT_FOUND.
    assert_eq!(
        reopened
            .read_file("other-owner", "inst-docs", &grant_id, "hello.md")
            .unwrap_err()
            .code(),
        "GRANT_NOT_FOUND"
    );
    assert_eq!(
        reopened
            .read_file("owner-1", "other-inst", &grant_id, "hello.md")
            .unwrap_err()
            .code(),
        "GRANT_NOT_FOUND"
    );

    // Authorized read/write/list works after reopen.
    let content = reopened
        .read_file("owner-1", "inst-docs", &grant_id, "hello.md")
        .unwrap();
    assert_eq!(content, b"# Hello");
}

#[test]
fn broker_enforces_path_traversal_symlink_escape_hardlink_and_readonly_refusals() {
    let tmp = TempDir::new("safety");
    let granted = tmp.path().join("granted");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(granted.join("sub")).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(granted.join("sub/doc.txt"), b"ok").unwrap();
    fs::write(outside.join("secret.txt"), b"TOP-SECRET").unwrap();

    // Plant symlinks escaping outside the granted directory.
    symlink(outside.join("secret.txt"), granted.join("escape-file.txt")).unwrap();
    symlink(&outside, granted.join("escape-dir")).unwrap();
    // Plant a hard-link alias inside the granted directory.
    fs::hard_link(outside.join("secret.txt"), granted.join("hardlink.txt")).unwrap();

    let store = FolderGrantStore::open_in_memory().unwrap();
    let ro = store
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-1".to_string(),
            label: "RO".to_string(),
            root_path: granted.clone(),
            access_mode: FolderAccessMode::ReadOnly,
        })
        .unwrap();
    let rw = store
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-1".to_string(),
            label: "RW".to_string(),
            root_path: granted.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    // Traversal, NUL, absolute paths, empty segments all refused with INVALID_PATH.
    for bad_path in [
        "../outside/secret.txt",
        "sub/../../outside/secret.txt",
        "/etc/passwd",
        "sub//doc.txt",
        "sub/doc.txt/",
        "bad\0name",
        "",
        ".",
    ] {
        let err = store
            .read_file("owner-1", "inst-1", &rw.grant_id, bad_path)
            .unwrap_err();
        assert_eq!(
            err.code(),
            "INVALID_PATH",
            "expected INVALID_PATH for {bad_path:?}, got {err}"
        );
    }

    // Symlink escape reads and writes refused with UNSAFE_ENTRY.
    assert_eq!(
        store
            .read_file("owner-1", "inst-1", &rw.grant_id, "escape-file.txt")
            .unwrap_err()
            .code(),
        "UNSAFE_ENTRY"
    );
    assert_eq!(
        store
            .read_file("owner-1", "inst-1", &rw.grant_id, "escape-dir/secret.txt")
            .unwrap_err()
            .code(),
        "UNSAFE_ENTRY"
    );
    assert_eq!(
        store
            .write_file("owner-1", "inst-1", &rw.grant_id, "escape-file.txt", b"x")
            .unwrap_err()
            .code(),
        "UNSAFE_ENTRY"
    );
    // Writing through hard-link alias refused with UNSAFE_ENTRY.
    assert_eq!(
        store
            .write_file("owner-1", "inst-1", &rw.grant_id, "hardlink.txt", b"x")
            .unwrap_err()
            .code(),
        "UNSAFE_ENTRY"
    );
    assert_eq!(
        fs::read(outside.join("secret.txt")).unwrap(),
        b"TOP-SECRET",
        "outside secret must remain untouched"
    );

    // Listing skips symlinks and returns only regular files and directories.
    let entries = store
        .list_dir("owner-1", "inst-1", &ro.grant_id, "")
        .unwrap();
    let names: Vec<(&str, FolderEntryKind)> =
        entries.iter().map(|e| (e.name.as_str(), e.kind)).collect();
    assert!(names.contains(&("sub", FolderEntryKind::Directory)));
    assert!(!names.iter().any(|(n, _)| n.starts_with("escape-")));

    // Read-only grant refuses writes and removes with READ_ONLY_GRANT.
    assert_eq!(
        store
            .write_file("owner-1", "inst-1", &ro.grant_id, "new.txt", b"nope")
            .unwrap_err()
            .code(),
        "READ_ONLY_GRANT"
    );
    assert_eq!(
        store
            .remove_file("owner-1", "inst-1", &ro.grant_id, "sub/doc.txt")
            .unwrap_err()
            .code(),
        "READ_ONLY_GRANT"
    );

    // Read-write grant writes and reads atomically, including nested subdirectory creation.
    store
        .write_file(
            "owner-1",
            "inst-1",
            &rw.grant_id,
            "nested/new.txt",
            b"hello",
        )
        .unwrap();
    assert_eq!(
        store
            .read_file("owner-1", "inst-1", &rw.grant_id, "nested/new.txt")
            .unwrap(),
        b"hello"
    );
}

#[test]
fn live_rename_and_replace_triggers_grant_identity_mismatch_and_blocks_access() {
    let tmp = TempDir::new("rename-replace");
    let granted = tmp.path().join("workspace");
    let moved = tmp.path().join("workspace-moved");
    fs::create_dir_all(&granted).unwrap();
    fs::write(granted.join("real.txt"), b"real").unwrap();

    let store = FolderGrantStore::open_in_memory().unwrap();
    let grant = store
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-1".to_string(),
            label: "Workspace".to_string(),
            root_path: granted.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    assert_eq!(
        store
            .read_file("owner-1", "inst-1", &grant.grant_id, "real.txt")
            .unwrap(),
        b"real"
    );

    // Rename original directory away and place a decoy directory at the exact original path.
    fs::rename(&granted, &moved).unwrap();
    fs::create_dir_all(&granted).unwrap();
    fs::write(granted.join("decoy.txt"), b"DECOY-SECRET").unwrap();

    // Every broker call must refuse with GRANT_IDENTITY_MISMATCH.
    assert_eq!(
        store
            .list_dir("owner-1", "inst-1", &grant.grant_id, "")
            .unwrap_err()
            .code(),
        "GRANT_IDENTITY_MISMATCH"
    );
    assert_eq!(
        store
            .read_file("owner-1", "inst-1", &grant.grant_id, "decoy.txt")
            .unwrap_err()
            .code(),
        "GRANT_IDENTITY_MISMATCH"
    );
    assert_eq!(
        store
            .write_file("owner-1", "inst-1", &grant.grant_id, "pwn.txt", b"bad")
            .unwrap_err()
            .code(),
        "GRANT_IDENTITY_MISMATCH"
    );
    assert!(!granted.join("pwn.txt").exists());
}

#[test]
fn revocation_fences_pre_publication_writes_and_subsequent_calls_and_enforces_quotas() {
    let tmp = TempDir::new("revoke-quota");
    let db_path = tmp.path().join("grants.sqlite");
    let granted = tmp.path().join("workspace");
    fs::create_dir_all(&granted).unwrap();

    let store = FolderGrantStore::open_with_quotas(
        &db_path,
        FolderQuotas {
            max_file_bytes: 32,
            max_list_entries: 16,
            max_cumulative_write_bytes: 48,
        },
    )
    .unwrap();
    let grant = store
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-1".to_string(),
            label: "Quota".to_string(),
            root_path: granted.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    // Quota enforcement on oversized single file and cumulative writes.
    assert_eq!(
        store
            .write_file("owner-1", "inst-1", &grant.grant_id, "big.txt", &[b'x'; 33])
            .unwrap_err()
            .code(),
        "QUOTA_EXCEEDED"
    );
    store
        .write_file("owner-1", "inst-1", &grant.grant_id, "a.txt", &[b'a'; 30])
        .unwrap();
    assert_eq!(
        store
            .write_file("owner-1", "inst-1", &grant.grant_id, "b.txt", &[b'b'; 20])
            .unwrap_err()
            .code(),
        "QUOTA_EXCEEDED"
    );

    // Pre-publication revocation boundary: revoke right before renameat cancels write cleanly.
    let store_clone = store.clone();
    let gid = grant.grant_id.clone();
    let err = store
        .write_file_with_hook(
            "owner-1",
            "inst-1",
            &grant.grant_id,
            "must-not-publish.txt",
            b"late",
            move || {
                store_clone.revoke("owner-1", &gid)?;
                Ok(())
            },
        )
        .unwrap_err();
    assert!(matches!(err, FolderGrantError::GrantRevoked));
    assert!(!granted.join("must-not-publish.txt").exists());
    // Staging temp file cleaned up too.
    let leftover_stage = fs::read_dir(&granted)
        .unwrap()
        .filter_map(|e| e.ok())
        .any(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(".chariox-stage-")
        });
    assert!(
        !leftover_stage,
        "temp staging file must be unlinked on abort"
    );

    // Subsequent calls return GRANT_REVOKED.
    assert_eq!(
        store
            .read_file("owner-1", "inst-1", &grant.grant_id, "a.txt")
            .unwrap_err()
            .code(),
        "GRANT_REVOKED"
    );
}

#[test]
fn reopened_grant_without_stable_identity_fails_closed() {
    let tmp = TempDir::new("empty-stable-id");
    let db_path = tmp.path().join("grants.sqlite");
    let workspace = tmp.path().join("notes");
    fs::create_dir_all(&workspace).unwrap();
    fs::write(workspace.join("hello.md"), b"secret").unwrap();

    let grant_id = {
        let store = FolderGrantStore::open(&db_path).unwrap();
        let rec = store
            .create_grant(CreateFolderGrant {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                label: "No Btime".to_string(),
                root_path: workspace.clone(),
                access_mode: FolderAccessMode::ReadWrite,
            })
            .unwrap();
        assert!(
            !rec.stable_identity.is_empty(),
            "created grant must record a non-empty stable identity"
        );
        rec.grant_id
    };

    // Simulate a persisted row whose filesystem lacked stable creation/generation identity.
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE app_folder_grants SET stable_identity = '' WHERE grant_id = ?1",
            [&grant_id],
        )
        .unwrap();
    }

    // Across restart/reopen, matching (st_dev, st_ino) alone MUST fail closed.
    let reopened = FolderGrantStore::open(&db_path).unwrap();
    assert_eq!(
        reopened
            .open_pinned_root("owner-1", "inst-1", &grant_id)
            .err()
            .expect("empty stable_identity must fail closed")
            .code(),
        "GRANT_IDENTITY_MISMATCH"
    );
    assert_eq!(
        reopened
            .list_dir("owner-1", "inst-1", &grant_id, "")
            .unwrap_err()
            .code(),
        "GRANT_IDENTITY_MISMATCH"
    );
    assert_eq!(
        reopened
            .read_file("owner-1", "inst-1", &grant_id, "hello.md")
            .unwrap_err()
            .code(),
        "GRANT_IDENTITY_MISMATCH"
    );
    assert_eq!(
        reopened
            .write_file("owner-1", "inst-1", &grant_id, "new.md", b"nope")
            .unwrap_err()
            .code(),
        "GRANT_IDENTITY_MISMATCH"
    );
    assert_eq!(
        reopened
            .remove_file("owner-1", "inst-1", &grant_id, "hello.md")
            .unwrap_err()
            .code(),
        "GRANT_IDENTITY_MISMATCH"
    );
}

#[test]
fn nested_write_cancelled_before_publication_creates_no_parent_directories() {
    let tmp = TempDir::new("nested-cancel");
    let granted = tmp.path().join("workspace");
    fs::create_dir_all(&granted).unwrap();

    let store = FolderGrantStore::open_in_memory().unwrap();
    let grant = store
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-1".to_string(),
            label: "Nested".to_string(),
            root_path: granted.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    let store_clone = store.clone();
    let gid = grant.grant_id.clone();
    let err = store
        .write_file_with_hook(
            "owner-1",
            "inst-1",
            &grant.grant_id,
            "deep/nested/must-not-exist.txt",
            b"secret",
            move || {
                store_clone.revoke("owner-1", &gid)?;
                Ok(())
            },
        )
        .unwrap_err();
    assert!(matches!(err, FolderGrantError::GrantRevoked));
    assert!(
        !granted.join("deep").exists(),
        "pre-publication cancellation must not create parent directories"
    );
    let leftover_stage = fs::read_dir(&granted)
        .unwrap()
        .filter_map(|e| e.ok())
        .any(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(".chariox-stage-")
        });
    assert!(!leftover_stage, "temp staging file must be unlinked");
}

#[test]
fn publication_boundary_serializes_rename_and_unlink_with_revocation() {
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    let tmp = TempDir::new("boundary-serialize");
    let granted = tmp.path().join("workspace");
    fs::create_dir_all(&granted).unwrap();

    // Part 1: serialize `renameat` publication with `revoke`.
    let store = FolderGrantStore::open_in_memory().unwrap();
    let grant = store
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-1".to_string(),
            label: "Serialize Write".to_string(),
            root_path: granted.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    let gate = Arc::new((Mutex::new((false, false)), Condvar::new()));
    let gate_hook = Arc::clone(&gate);
    let writer_store = store.clone();
    let writer_gid = grant.grant_id.clone();
    let writer = std::thread::spawn(move || {
        writer_store.write_file_with_boundary_hook(
            "owner-1",
            "inst-1",
            &writer_gid,
            "nested/published.txt",
            b"atomic",
            move || {
                let (lock, cv) = &*gate_hook;
                let mut state = lock.lock().unwrap();
                state.0 = true;
                cv.notify_all();
                while !state.1 {
                    state = cv.wait(state).unwrap();
                }
                Ok(())
            },
        )
    });

    // Wait until writer is INSIDE the publication lock (past require_active, before renameat).
    {
        let (lock, cv) = &*gate;
        let mut state = lock.lock().unwrap();
        while !state.0 {
            state = cv.wait(state).unwrap();
        }
    }

    // Start revoke on another thread: it MUST block until renameat completes and never ack early.
    let revoke_done = Arc::new(Mutex::new(false));
    let revoke_done_t = Arc::clone(&revoke_done);
    let revoker_store = store.clone();
    let revoker_gid = grant.grant_id.clone();
    let revoker = std::thread::spawn(move || {
        revoker_store.revoke("owner-1", &revoker_gid).unwrap();
        *revoke_done_t.lock().unwrap() = true;
    });

    std::thread::sleep(Duration::from_millis(80));
    assert!(
        !*revoke_done.lock().unwrap(),
        "revoke must block while a writer holds the publication boundary lock"
    );

    // Release writer -> renameat finishes, then revoke completes and acknowledges.
    {
        let (lock, cv) = &*gate;
        let mut state = lock.lock().unwrap();
        state.1 = true;
        cv.notify_all();
    }
    writer.join().unwrap().unwrap();
    revoker.join().unwrap();
    assert!(*revoke_done.lock().unwrap());
    assert_eq!(
        fs::read(granted.join("nested/published.txt")).unwrap(),
        b"atomic"
    );
    // After revoke acknowledges, no further write or remove can succeed.
    assert_eq!(
        store
            .remove_file("owner-1", "inst-1", &grant.grant_id, "nested/published.txt")
            .unwrap_err()
            .code(),
        "GRANT_REVOKED"
    );

    // Part 2: serialize `unlinkat` with `revoke`.
    let grant2 = store
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-1".to_string(),
            label: "Serialize Remove".to_string(),
            root_path: granted.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    let gate2 = Arc::new((Mutex::new((false, false)), Condvar::new()));
    let gate2_hook = Arc::clone(&gate2);
    let rm_store = store.clone();
    let rm_gid = grant2.grant_id.clone();
    let remover = std::thread::spawn(move || {
        rm_store.remove_file_with_boundary_hook(
            "owner-1",
            "inst-1",
            &rm_gid,
            "nested/published.txt",
            move || {
                let (lock, cv) = &*gate2_hook;
                let mut state = lock.lock().unwrap();
                state.0 = true;
                cv.notify_all();
                while !state.1 {
                    state = cv.wait(state).unwrap();
                }
                Ok(())
            },
        )
    });

    {
        let (lock, cv) = &*gate2;
        let mut state = lock.lock().unwrap();
        while !state.0 {
            state = cv.wait(state).unwrap();
        }
    }

    let revoke2_done = Arc::new(Mutex::new(false));
    let revoke2_done_t = Arc::clone(&revoke2_done);
    let revoker2_store = store.clone();
    let revoker2_gid = grant2.grant_id.clone();
    let revoker2 = std::thread::spawn(move || {
        revoker2_store.revoke("owner-1", &revoker2_gid).unwrap();
        *revoke2_done_t.lock().unwrap() = true;
    });

    std::thread::sleep(Duration::from_millis(80));
    assert!(
        !*revoke2_done.lock().unwrap(),
        "revoke must block while a remove holds the publication boundary lock"
    );

    {
        let (lock, cv) = &*gate2;
        let mut state = lock.lock().unwrap();
        state.1 = true;
        cv.notify_all();
    }
    remover.join().unwrap().unwrap();
    revoker2.join().unwrap();
    assert!(!granted.join("nested/published.txt").exists());
}

#[test]
fn broker_cas_write_and_remove_detect_concurrent_host_edits() {
    use sha2::{Digest, Sha256};

    let tmp = TempDir::new("cas-broker");
    let granted = tmp.path().join("workspace");
    fs::create_dir_all(&granted).unwrap();
    fs::write(granted.join("doc.md"), b"v1").unwrap();
    let v1_hash: [u8; 32] = Sha256::digest(b"v1").into();

    let store = FolderGrantStore::open_in_memory().unwrap();
    let grant = store
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-1".to_string(),
            label: "CAS".to_string(),
            root_path: granted.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    // Simulate concurrent host modification to v2.
    fs::write(granted.join("doc.md"), b"v2-host").unwrap();

    // CAS write with stale v1 hash fails with CONFLICT and preserves host bytes.
    let err = store
        .write_file_if_base_matches(
            "owner-1",
            "inst-1",
            &grant.grant_id,
            "doc.md",
            b"v2-harness",
            Some(v1_hash),
        )
        .unwrap_err();
    assert_eq!(err.code(), "CONFLICT");
    assert_eq!(fs::read(granted.join("doc.md")).unwrap(), b"v2-host");

    // CAS remove with stale v1 hash also fails with CONFLICT and preserves host bytes.
    let err = store
        .remove_file_if_base_matches("owner-1", "inst-1", &grant.grant_id, "doc.md", v1_hash)
        .unwrap_err();
    assert_eq!(err.code(), "CONFLICT");
    assert_eq!(fs::read(granted.join("doc.md")).unwrap(), b"v2-host");

    // CAS create (`expected = None`) fails with CONFLICT when host concurrently created file.
    fs::write(granted.join("new.md"), b"host-created").unwrap();
    let err = store
        .write_file_if_base_matches(
            "owner-1",
            "inst-1",
            &grant.grant_id,
            "new.md",
            b"harness-created",
            None,
        )
        .unwrap_err();
    assert_eq!(err.code(), "CONFLICT");
    assert_eq!(fs::read(granted.join("new.md")).unwrap(), b"host-created");

    // CAS write with current v2 hash succeeds.
    let v2_hash: [u8; 32] = Sha256::digest(b"v2-host").into();
    store
        .write_file_if_base_matches(
            "owner-1",
            "inst-1",
            &grant.grant_id,
            "doc.md",
            b"v3-merged",
            Some(v2_hash),
        )
        .unwrap();
    assert_eq!(fs::read(granted.join("doc.md")).unwrap(), b"v3-merged");
}

#[test]
fn publication_boundary_serializes_across_independent_store_handles() {
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    let tmp = TempDir::new("independent-handles-fence");
    let db_path = tmp.path().join("grants.sqlite");
    let granted = tmp.path().join("workspace");
    fs::create_dir_all(&granted).unwrap();

    // Open TWO completely independent `FolderGrantStore::open` handles against the exact
    // same SQLite file (not `.clone()`).
    let writer_store = FolderGrantStore::open(&db_path).unwrap();
    let revoker_store = FolderGrantStore::open(&db_path).unwrap();

    let grant = writer_store
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-1".to_string(),
            label: "Shared Fence Write".to_string(),
            root_path: granted.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    // Part 1: independent handle `revoke` MUST serialize against `write_file` boundary.
    let gate = Arc::new((Mutex::new((false, false)), Condvar::new()));
    let gate_hook = Arc::clone(&gate);
    let w_gid = grant.grant_id.clone();
    let w_store = writer_store.clone();
    let writer = std::thread::spawn(move || {
        w_store.write_file_with_boundary_hook(
            "owner-1",
            "inst-1",
            &w_gid,
            "shared/out.txt",
            b"from-handle-1",
            move || {
                let (lock, cv) = &*gate_hook;
                let mut state = lock.lock().unwrap();
                state.0 = true;
                cv.notify_all();
                while !state.1 {
                    state = cv.wait(state).unwrap();
                }
                Ok(())
            },
        )
    });

    {
        let (lock, cv) = &*gate;
        let mut state = lock.lock().unwrap();
        while !state.0 {
            state = cv.wait(state).unwrap();
        }
    }

    let revoke_done = Arc::new(Mutex::new(false));
    let revoke_done_t = Arc::clone(&revoke_done);
    let r_gid = grant.grant_id.clone();
    let r_store = revoker_store.clone();
    let revoker = std::thread::spawn(move || {
        r_store.revoke("owner-1", &r_gid).unwrap();
        *revoke_done_t.lock().unwrap() = true;
    });

    std::thread::sleep(Duration::from_millis(80));
    assert!(
        !*revoke_done.lock().unwrap(),
        "independent FolderGrantStore::open handle must block revoke while another handle holds publication fence"
    );

    {
        let (lock, cv) = &*gate;
        let mut state = lock.lock().unwrap();
        state.1 = true;
        cv.notify_all();
    }
    writer.join().unwrap().unwrap();
    revoker.join().unwrap();
    assert!(*revoke_done.lock().unwrap());
    assert_eq!(
        fs::read(granted.join("shared/out.txt")).unwrap(),
        b"from-handle-1"
    );
    assert_eq!(
        writer_store
            .write_file(
                "owner-1",
                "inst-1",
                &grant.grant_id,
                "shared/late.txt",
                b"no"
            )
            .unwrap_err()
            .code(),
        "GRANT_REVOKED"
    );

    // Part 2: independent handle `revoke_for_installation` MUST serialize against `remove_file`.
    let grant2 = writer_store
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-2".to_string(),
            label: "Shared Fence Remove".to_string(),
            root_path: granted.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    let gate2 = Arc::new((Mutex::new((false, false)), Condvar::new()));
    let gate2_hook = Arc::clone(&gate2);
    let rm_gid = grant2.grant_id.clone();
    let rm_store = writer_store.clone();
    let remover = std::thread::spawn(move || {
        rm_store.remove_file_with_boundary_hook(
            "owner-1",
            "inst-2",
            &rm_gid,
            "shared/out.txt",
            move || {
                let (lock, cv) = &*gate2_hook;
                let mut state = lock.lock().unwrap();
                state.0 = true;
                cv.notify_all();
                while !state.1 {
                    state = cv.wait(state).unwrap();
                }
                Ok(())
            },
        )
    });

    {
        let (lock, cv) = &*gate2;
        let mut state = lock.lock().unwrap();
        while !state.0 {
            state = cv.wait(state).unwrap();
        }
    }

    let inst_revoke_done = Arc::new(Mutex::new(false));
    let inst_revoke_done_t = Arc::clone(&inst_revoke_done);
    let revoker2 = std::thread::spawn(move || {
        let count = revoker_store
            .revoke_for_installation("owner-1", "inst-2")
            .unwrap();
        assert_eq!(count, 1);
        *inst_revoke_done_t.lock().unwrap() = true;
    });

    std::thread::sleep(Duration::from_millis(80));
    assert!(
        !*inst_revoke_done.lock().unwrap(),
        "independent handle revoke_for_installation must block while remove holds publication fence"
    );

    {
        let (lock, cv) = &*gate2;
        let mut state = lock.lock().unwrap();
        state.1 = true;
        cv.notify_all();
    }
    remover.join().unwrap().unwrap();
    revoker2.join().unwrap();
    assert!(!granted.join("shared/out.txt").exists());
}

#[test]
fn broker_cas_atomic_syscalls_preserve_host_edits_inside_publication_gap() {
    use sha2::{Digest, Sha256};

    let tmp = TempDir::new("cas-gap-race");
    let granted = tmp.path().join("workspace");
    fs::create_dir_all(&granted).unwrap();
    fs::write(granted.join("inplace.md"), b"v1-base").unwrap();
    fs::write(granted.join("atomic.md"), b"v1-base").unwrap();
    fs::write(granted.join("deleted.md"), b"v1-base").unwrap();
    fs::write(granted.join("remove-race.md"), b"v1-base").unwrap();
    let v1_hash: [u8; 32] = Sha256::digest(b"v1-base").into();

    let store = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
    let grant = store
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-1".to_string(),
            label: "CAS Gap".to_string(),
            root_path: granted.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    // Case A: new-file create (`expected = None`) where host creates the file AFTER pre-check,
    // right before atomic `linkat` no-replace publication.
    let target_new = granted.join("race-create.md");
    let err = store
        .write_file_if_base_matches_with_boundary_hook(
            "owner-1",
            "inst-1",
            &grant.grant_id,
            "race-create.md",
            b"harness-new",
            None,
            move || {
                fs::write(&target_new, b"host-created-in-gap").unwrap();
                Ok(())
            },
        )
        .unwrap_err();
    assert_eq!(err.code(), "CONFLICT");
    assert_eq!(
        fs::read(granted.join("race-create.md")).unwrap(),
        b"host-created-in-gap",
        "atomic no-replace create must never overwrite concurrently created host file"
    );

    // Case B: replacement (`expected = Some(v1)`) where host edits file IN PLACE inside the gap.
    let target_inplace = granted.join("inplace.md");
    let err = store
        .write_file_if_base_matches_with_boundary_hook(
            "owner-1",
            "inst-1",
            &grant.grant_id,
            "inplace.md",
            b"harness-v2",
            Some(v1_hash),
            move || {
                fs::write(&target_inplace, b"host-inplace-edit-in-gap").unwrap();
                Ok(())
            },
        )
        .unwrap_err();
    assert_eq!(err.code(), "CONFLICT");
    assert_eq!(
        fs::read(granted.join("inplace.md")).unwrap(),
        b"host-inplace-edit-in-gap",
        "atomic swap-and-verify must restore in-place host edit made inside the gap"
    );

    // Case C: replacement (`expected = Some(v1)`) where host atomically renames a new inode over
    // the file inside the gap (standard native editor save behavior).
    let target_atomic = granted.join("atomic.md");
    let tmp_editor = granted.join("editor-save.tmp");
    let err = store
        .write_file_if_base_matches_with_boundary_hook(
            "owner-1",
            "inst-1",
            &grant.grant_id,
            "atomic.md",
            b"harness-v2",
            Some(v1_hash),
            move || {
                fs::write(&tmp_editor, b"host-atomic-rename-in-gap").unwrap();
                fs::rename(&tmp_editor, &target_atomic).unwrap();
                Ok(())
            },
        )
        .unwrap_err();
    assert_eq!(err.code(), "CONFLICT");
    assert_eq!(
        fs::read(granted.join("atomic.md")).unwrap(),
        b"host-atomic-rename-in-gap",
        "atomic swap-and-verify must restore host file replaced via atomic rename in gap"
    );

    // Case D: replacement (`expected = Some(v1)`) where host deletes file inside the gap.
    let target_deleted = granted.join("deleted.md");
    let err = store
        .write_file_if_base_matches_with_boundary_hook(
            "owner-1",
            "inst-1",
            &grant.grant_id,
            "deleted.md",
            b"harness-v2",
            Some(v1_hash),
            move || {
                fs::remove_file(&target_deleted).unwrap();
                Ok(())
            },
        )
        .unwrap_err();
    assert_eq!(err.code(), "CONFLICT");
    assert!(
        !granted.join("deleted.md").exists(),
        "concurrently deleted host file must not be resurrected by stale replacement"
    );

    // Case E: CAS removal (`expected = Some(v1)`) where host edits file inside the gap.
    let target_rm = granted.join("remove-race.md");
    let err = store
        .remove_file_if_base_matches_with_boundary_hook(
            "owner-1",
            "inst-1",
            &grant.grant_id,
            "remove-race.md",
            v1_hash,
            move || {
                fs::write(&target_rm, b"host-saved-before-remove").unwrap();
                Ok(())
            },
        )
        .unwrap_err();
    assert_eq!(err.code(), "CONFLICT");
    assert_eq!(
        fs::read(granted.join("remove-race.md")).unwrap(),
        b"host-saved-before-remove",
        "quarantine-and-verify remove must restore concurrently modified host file"
    );

    // Verify zero leftover temporary staging or quarantine files remain in the workspace.
    let leftovers: Vec<String> = fs::read_dir(&granted)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|name| name.starts_with(".chariox-stage-"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "unexpected leftover temp files after conflict recovery: {leftovers:?}"
    );
}

#[test]
fn cas_post_exchange_and_post_quarantine_preserve_displaced_host_files_without_unlinking() {
    use sha2::{Digest, Sha256};

    let tmp = TempDir::new("cas-recovery-preserve");
    let granted = tmp.path().join("workspace");
    fs::create_dir_all(&granted).unwrap();
    fs::write(granted.join("swap.md"), b"v1-base").unwrap();
    fs::write(granted.join("del.md"), b"v1-base").unwrap();
    let v1_hash: [u8; 32] = Sha256::digest(b"v1-base").into();

    let store = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
    let grant = store
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-1".to_string(),
            label: "CAS Recovery".to_string(),
            root_path: granted.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    // Case 1: Post-exchange race — host edits `swap.md` to v2 before the atomic exchange,
    // and then another host save replaces `swap.md` with v3 right AFTER the exchange (before
    // the restore check). Neither v3 nor the displaced v2 host inode may be lost or unlinked.
    let swap_target_pre = granted.join("swap.md");
    let swap_target_post = granted.join("swap.md");
    let swap_tmp_post = granted.join("host-v3.tmp");
    let err = store
        .write_file_if_base_matches_with_post_exchange_hook(
            "owner-1",
            "inst-1",
            &grant.grant_id,
            "swap.md",
            b"harness-v2",
            v1_hash,
            move || {
                fs::write(&swap_target_pre, b"host-v2-displaced").unwrap();
                Ok(())
            },
            move || {
                fs::write(&swap_tmp_post, b"host-v3-newer").unwrap();
                fs::rename(&swap_tmp_post, &swap_target_post).unwrap();
            },
        )
        .unwrap_err();
    assert_eq!(err.code(), "PUBLISHED_RECOVERY_PRESERVED");
    assert!(err.is_post_publish_uncertain());
    let recovery_path = match err {
        FolderGrantError::PublishedRecoveryPreserved {
            path,
            recovery_path,
            ..
        } => {
            assert_eq!(path, "swap.md");
            recovery_path
        }
        other => panic!("expected PublishedRecoveryPreserved, got {other:?}"),
    };
    assert_eq!(
        fs::read(granted.join("swap.md")).unwrap(),
        b"host-v3-newer",
        "newer host file at live path must remain untouched"
    );
    assert_eq!(
        fs::read(granted.join(&recovery_path)).unwrap(),
        b"host-v2-displaced",
        "displaced host edit must be preserved under recovery path (never unlinked by Drop)"
    );

    // Case 2: Post-quarantine race — host edits `del.md` to v2 before quarantine rename, and
    // then another host save creates v3 at `del.md` right AFTER quarantine (before restore linkat).
    // Neither v3 nor the quarantined v2 host edit may be lost or unlinked.
    let del_target_pre = granted.join("del.md");
    let del_target_post = granted.join("del.md");
    let err = store
        .remove_file_if_base_matches_with_post_quarantine_hook(
            "owner-1",
            "inst-1",
            &grant.grant_id,
            "del.md",
            v1_hash,
            move || {
                fs::write(&del_target_pre, b"host-v2-quarantined").unwrap();
                Ok(())
            },
            move || {
                fs::write(&del_target_post, b"host-v3-recreated").unwrap();
            },
        )
        .unwrap_err();
    assert_eq!(err.code(), "PUBLISHED_RECOVERY_PRESERVED");
    let del_recovery = match err {
        FolderGrantError::PublishedRecoveryPreserved {
            path,
            recovery_path,
            ..
        } => {
            assert_eq!(path, "del.md");
            recovery_path
        }
        other => panic!("expected PublishedRecoveryPreserved, got {other:?}"),
    };
    assert_eq!(
        fs::read(granted.join("del.md")).unwrap(),
        b"host-v3-recreated",
        "recreated host file at live path must remain untouched"
    );
    assert_eq!(
        fs::read(granted.join(&del_recovery)).unwrap(),
        b"host-v2-quarantined",
        "quarantined host edit must be preserved under recovery path (never unlinked)"
    );

    // Zero hidden `.chariox-stage-*` files left behind (displaced edits were moved to visible recovery paths).
    let hidden_leftovers: Vec<String> = fs::read_dir(&granted)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|name| name.starts_with(".chariox-stage-"))
        .collect();
    assert!(
        hidden_leftovers.is_empty(),
        "unexpected hidden temp files left behind: {hidden_leftovers:?}"
    );
}

#[test]
fn cas_write_and_remove_preserve_displaced_inode_when_native_editor_writes_after_hash_before_unlink(
) {
    use sha2::{Digest, Sha256};
    use std::io::{Seek, SeekFrom, Write};

    let tmp = TempDir::new("cas-pre-unlink-editor");
    let granted = tmp.path().join("workspace");
    fs::create_dir_all(&granted).unwrap();
    fs::write(granted.join("doc.md"), b"v1-base").unwrap();
    fs::write(granted.join("del.md"), b"v1-base").unwrap();
    let v1_hash: [u8; 32] = Sha256::digest(b"v1-base").into();

    let store = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
    let grant = store
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-1".to_string(),
            label: "Pre-Unlink Editor".to_string(),
            root_path: granted.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    // Case 1 (Write): Native editor holds an open O_RDWR handle on `doc.md` (the displaced
    // inode) and saves new bytes AFTER the broker's hash check matched `v1_hash` and BEFORE
    // `unlinkat`. Broker MUST NOT unlink the displaced inode or report Ok; it must preserve
    // the displaced inode under a visible recovery path so the editor's saved bytes survive.
    let mut editor_write_fd = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(granted.join("doc.md"))
        .unwrap();
    let err = store
        .write_file_if_base_matches_with_pre_unlink_hook(
            "owner-1",
            "inst-1",
            &grant.grant_id,
            "doc.md",
            b"harness-v2",
            v1_hash,
            move || {
                editor_write_fd.set_len(0).unwrap();
                editor_write_fd.seek(SeekFrom::Start(0)).unwrap();
                editor_write_fd
                    .write_all(b"native-editor-in-place-save")
                    .unwrap();
                editor_write_fd.sync_all().unwrap();
            },
        )
        .unwrap_err();
    assert_eq!(err.code(), "PUBLISHED_RECOVERY_PRESERVED");
    assert!(err.is_post_publish_uncertain());
    let recovery_path = match err {
        FolderGrantError::PublishedRecoveryPreserved {
            path,
            recovery_path,
            ..
        } => {
            assert_eq!(path, "doc.md");
            recovery_path
        }
        other => panic!("expected PublishedRecoveryPreserved, got {other:?}"),
    };
    assert_eq!(fs::read(granted.join("doc.md")).unwrap(), b"harness-v2");
    assert_eq!(
        fs::read(granted.join(&recovery_path)).unwrap(),
        b"native-editor-in-place-save",
        "native editor's post-hash in-place save must be preserved at reported recovery path"
    );

    // Case 2 (Remove): Native editor holds an open O_RDWR handle on `del.md` and saves bytes
    // AFTER quarantine hash match and BEFORE `unlinkat`. Broker MUST preserve the quarantined
    // inode under a visible recovery path instead of unlinking it.
    let mut editor_del_fd = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(granted.join("del.md"))
        .unwrap();
    let err = store
        .remove_file_if_base_matches_with_pre_unlink_hook(
            "owner-1",
            "inst-1",
            &grant.grant_id,
            "del.md",
            v1_hash,
            move || {
                editor_del_fd.set_len(0).unwrap();
                editor_del_fd.seek(SeekFrom::Start(0)).unwrap();
                editor_del_fd
                    .write_all(b"native-editor-saved-before-remove-unlink")
                    .unwrap();
                editor_del_fd.sync_all().unwrap();
            },
        )
        .unwrap_err();
    assert_eq!(err.code(), "PUBLISHED_RECOVERY_PRESERVED");
    let del_recovery = match err {
        FolderGrantError::PublishedRecoveryPreserved {
            path,
            recovery_path,
            ..
        } => {
            assert_eq!(path, "del.md");
            recovery_path
        }
        other => panic!("expected PublishedRecoveryPreserved, got {other:?}"),
    };
    assert_eq!(
        fs::read(granted.join(&del_recovery)).unwrap(),
        b"native-editor-saved-before-remove-unlink",
        "native editor's post-hash save during removal must be preserved at reported recovery path"
    );
}

#[test]
fn cas_reverse_swap_gap_preserves_newer_host_file_under_visible_recovery_path() {
    use sha2::{Digest, Sha256};

    let tmp = TempDir::new("cas-reverse-swap-gap");
    let granted = tmp.path().join("workspace");
    fs::create_dir_all(&granted).unwrap();
    fs::write(granted.join("gap.md"), b"v1-base").unwrap();
    let v1_hash: [u8; 32] = Sha256::digest(b"v1-base").into();

    let store = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
    let grant = store
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-1".to_string(),
            label: "Reverse Swap Gap".to_string(),
            root_path: granted.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    // 1. Host edits `gap.md` to v2 before exchange (triggering hash mismatch -> restore path).
    // 2. Right BETWEEN the destination inode identity check and the reverse atomic swap,
    //    host replaces `gap.md` with v3! The reverse swap moves v2 back to `gap.md` and moves
    //    v3 into the hidden temp name. Broker MUST detect that the hidden temp no longer holds
    //    `staged_ino`, move v3 to a visible recovery path, and return `PublishedRecoveryPreserved`
    //    (NOT an ordinary `Conflict` with no recovery path!).
    let target_pre = granted.join("gap.md");
    let target_gap = granted.join("gap.md");
    let tmp_v3 = granted.join("host-v3-gap.tmp");
    let err = store
        .write_file_if_base_matches_with_reverse_swap_gap_hook(
            "owner-1",
            "inst-1",
            &grant.grant_id,
            "gap.md",
            b"harness-v2",
            v1_hash,
            move || {
                fs::write(&target_pre, b"host-v2-displaced").unwrap();
                Ok(())
            },
            move || {
                fs::write(&tmp_v3, b"host-v3-in-reverse-swap-gap").unwrap();
                fs::rename(&tmp_v3, &target_gap).unwrap();
            },
        )
        .unwrap_err();
    assert_eq!(err.code(), "PUBLISHED_RECOVERY_PRESERVED");
    assert!(err.is_post_publish_uncertain());
    let recovery_path = match err {
        FolderGrantError::PublishedRecoveryPreserved {
            path,
            recovery_path,
            ..
        } => {
            assert_eq!(path, "gap.md");
            recovery_path
        }
        other => panic!("expected PublishedRecoveryPreserved, got {other:?}"),
    };
    assert!(
        !recovery_path.contains(".chariox-stage-"),
        "recovery path must be a visible sibling filename, not hidden temp: {recovery_path}"
    );
    assert_eq!(
        fs::read(granted.join("gap.md")).unwrap(),
        b"host-v2-displaced"
    );
    assert_eq!(
        fs::read(granted.join(&recovery_path)).unwrap(),
        b"host-v3-in-reverse-swap-gap",
        "newer host edit displaced during reverse swap gap must be preserved at reported recovery path"
    );

    let hidden_leftovers: Vec<String> = fs::read_dir(&granted)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|name| name.starts_with(".chariox-stage-"))
        .collect();
    assert!(
        hidden_leftovers.is_empty(),
        "unexpected hidden temp files left behind after reverse-swap gap recovery: {hidden_leftovers:?}"
    );
}

#[test]
fn cas_reverse_swap_preserves_staged_inode_when_native_editor_opens_it_before_reverse_swap() {
    use sha2::{Digest, Sha256};
    use std::io::{Seek, SeekFrom, Write};
    use std::sync::{Arc, Mutex};

    let tmp = TempDir::new("cas-reverse-swap-editor");
    let granted = tmp.path().join("workspace");
    fs::create_dir_all(&granted).unwrap();
    fs::write(granted.join("rev-editor.md"), b"v1-base").unwrap();
    let v1_hash: [u8; 32] = Sha256::digest(b"v1-base").into();

    let store = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
    let grant = store
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-1".to_string(),
            label: "Reverse Swap Editor".to_string(),
            root_path: granted.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    // 1. Host edits `rev-editor.md` to v2 before exchange (forcing reverse swap rollback).
    // 2. While `staged_ino` is briefly exposed at `rev-editor.md` (before reverse swap),
    //    a native editor opens `rev-editor.md` with O_RDWR (no writes yet).
    // 3. Broker reverse-swaps v2 back to `rev-editor.md`, sees `staged_ino` now at the temp
    //    name has an active writer, and MUST preserve it at a visible recovery path instead
    //    of unlinking it.
    let target_pre = granted.join("rev-editor.md");
    let target_open = granted.join("rev-editor.md");
    let held_editor_fd: Arc<Mutex<Option<fs::File>>> = Arc::new(Mutex::new(None));
    let held_editor_fd_hook = Arc::clone(&held_editor_fd);
    let err = store
        .write_file_if_base_matches_with_reverse_swap_gap_hook(
            "owner-1",
            "inst-1",
            &grant.grant_id,
            "rev-editor.md",
            b"harness-v2",
            v1_hash,
            move || {
                fs::write(&target_pre, b"host-v2-displaced").unwrap();
                Ok(())
            },
            move || {
                let fd = fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&target_open)
                    .unwrap();
                *held_editor_fd_hook.lock().unwrap() = Some(fd);
            },
        )
        .unwrap_err();
    assert_eq!(err.code(), "PUBLISHED_RECOVERY_PRESERVED");
    assert!(err.is_post_publish_uncertain());
    let recovery_path = match err {
        FolderGrantError::PublishedRecoveryPreserved {
            path,
            recovery_path,
            ..
        } => {
            assert_eq!(path, "rev-editor.md");
            recovery_path
        }
        other => panic!("expected PublishedRecoveryPreserved, got {other:?}"),
    };

    // Native editor saves through its open FD AFTER the broker returned.
    {
        let mut guard = held_editor_fd.lock().unwrap();
        let fd = guard.as_mut().expect("editor FD was opened");
        fd.set_len(0).unwrap();
        fd.seek(SeekFrom::Start(0)).unwrap();
        fd.write_all(b"editor-saved-on-staged-inode").unwrap();
        fd.sync_all().unwrap();
    }
    drop(held_editor_fd);

    assert_eq!(
        fs::read(granted.join("rev-editor.md")).unwrap(),
        b"host-v2-displaced",
        "live path must hold restored host-v2"
    );
    assert_eq!(
        fs::read(granted.join(&recovery_path)).unwrap(),
        b"editor-saved-on-staged-inode",
        "native editor save on briefly visible staged inode must survive at visible recovery path"
    );
    let hidden_leftovers: Vec<String> = fs::read_dir(&granted)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|name| name.starts_with(".chariox-stage-"))
        .collect();
    assert!(
        hidden_leftovers.is_empty(),
        "unexpected hidden temp files left behind: {hidden_leftovers:?}"
    );
}

#[test]
fn cas_write_and_remove_preserve_displaced_inode_when_closed_fd_writable_shared_mmap_exists() {
    use sha2::{Digest, Sha256};
    use std::os::fd::AsRawFd;

    let tmp = TempDir::new("cas-closed-fd-mmap");
    let granted = tmp.path().join("workspace");
    fs::create_dir_all(&granted).unwrap();
    let initial = b"v1-base-padding-for-mmap";
    let updated_write = b"MMAP-WRITE-AFTER-CLOSE!!";
    let updated_remove = b"MMAP-REMOV-AFTER-CLOSE!!";
    assert_eq!(initial.len(), updated_write.len());
    assert_eq!(initial.len(), updated_remove.len());

    fs::write(granted.join("mmap-doc.md"), initial).unwrap();
    fs::write(granted.join("mmap-del.md"), initial).unwrap();
    let v1_hash: [u8; 32] = Sha256::digest(initial).into();

    let store = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
    let grant = store
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-1".to_string(),
            label: "Closed-FD Writable Shared Mmap".to_string(),
            root_path: granted.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    // Case 1 (Write): map `mmap-doc.md` with MAP_SHARED | PROT_WRITE, then IMMEDIATELY close
    // the file descriptor so zero open FDs exist before CAS write runs.
    let map_write_ptr = {
        let f = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(granted.join("mmap-doc.md"))
            .unwrap();
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                initial.len(),
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                f.as_raw_fd(),
                0,
            )
        };
        assert_ne!(ptr, libc::MAP_FAILED, "mmap(MAP_SHARED|PROT_WRITE) failed");
        drop(f);
        ptr
    };

    let err = store
        .write_file_if_base_matches(
            "owner-1",
            "inst-1",
            &grant.grant_id,
            "mmap-doc.md",
            b"harness-v2",
            Some(v1_hash),
        )
        .unwrap_err();
    assert_eq!(err.code(), "PUBLISHED_RECOVERY_PRESERVED");
    assert!(err.is_post_publish_uncertain());
    let write_recovery = match err {
        FolderGrantError::PublishedRecoveryPreserved {
            path,
            recovery_path,
            ..
        } => {
            assert_eq!(path, "mmap-doc.md");
            recovery_path
        }
        other => panic!("expected PublishedRecoveryPreserved, got {other:?}"),
    };

    // Write through the still-live writable shared mapping AFTER CAS write returned!
    unsafe {
        std::ptr::copy_nonoverlapping(
            updated_write.as_ptr(),
            map_write_ptr as *mut u8,
            updated_write.len(),
        );
        assert_eq!(
            libc::msync(map_write_ptr, updated_write.len(), libc::MS_SYNC),
            0
        );
        assert_eq!(libc::munmap(map_write_ptr, updated_write.len()), 0);
    }
    assert_eq!(
        fs::read(granted.join("mmap-doc.md")).unwrap(),
        b"harness-v2"
    );
    assert_eq!(
        fs::read(granted.join(&write_recovery)).unwrap(),
        updated_write,
        "bytes written via closed-FD writable shared mmap must survive at recovery path"
    );

    // Case 2 (Remove): map `mmap-del.md` with MAP_SHARED | PROT_WRITE, close FD immediately,
    // then run CAS remove.
    let map_del_ptr = {
        let f = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(granted.join("mmap-del.md"))
            .unwrap();
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                initial.len(),
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                f.as_raw_fd(),
                0,
            )
        };
        assert_ne!(ptr, libc::MAP_FAILED, "mmap(MAP_SHARED|PROT_WRITE) failed");
        drop(f);
        ptr
    };

    let err = store
        .remove_file_if_base_matches("owner-1", "inst-1", &grant.grant_id, "mmap-del.md", v1_hash)
        .unwrap_err();
    assert_eq!(err.code(), "PUBLISHED_RECOVERY_PRESERVED");
    assert!(err.is_post_publish_uncertain());
    let del_recovery = match err {
        FolderGrantError::PublishedRecoveryPreserved {
            path,
            recovery_path,
            ..
        } => {
            assert_eq!(path, "mmap-del.md");
            recovery_path
        }
        other => panic!("expected PublishedRecoveryPreserved, got {other:?}"),
    };

    unsafe {
        std::ptr::copy_nonoverlapping(
            updated_remove.as_ptr(),
            map_del_ptr as *mut u8,
            updated_remove.len(),
        );
        assert_eq!(
            libc::msync(map_del_ptr, updated_remove.len(), libc::MS_SYNC),
            0
        );
        assert_eq!(libc::munmap(map_del_ptr, updated_remove.len()), 0);
    }
    assert!(!granted.join("mmap-del.md").exists());
    assert_eq!(
        fs::read(granted.join(&del_recovery)).unwrap(),
        updated_remove,
        "bytes written via closed-FD writable shared mmap during remove must survive at recovery path"
    );
}
