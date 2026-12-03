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
