// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Red/green regression tests for START_BLOCKERS Draft A (rows 2860, 2900, 2903, 2905).
//! Every test boots a real signed-in `DaemonApp::bootstrap` on disk with one damaged or
//! locked App sidecar file and verifies:
//! 1. The kernel starts and serves healthy Rooms.
//! 2. The damaged or locked file stays untouched byte-for-byte on disk.
//! 3. Rights stay closed while unreadable/locked, with a plain notice (no paths or inner names).
//! 4. Once the file is restored or unlocked, the subsystem recovers automatically without restart.

use std::ffi::CString;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use chariox_app_runtime::harnesses::{HarnessRunRequest, HarnessScope};
use chariox_app_runtime::scheduled_events::{
    LifecycleStanding, ScheduleSpec, ScheduledEventStore, UpsertScheduleRequest,
};

use crate::app::{DaemonApp, KernelSessionService};
use crate::config::{DaemonConfig, PersistedCloudRelayProfile};
use crate::local::{AppFolderAccessMode, AppRequestErrorCode};
use crate::runtime::app_control::AppControlService;
use crate::runtime::app_folder_grants::{cleanup_empty_new_sqlite_file, AppFolderGrantsControl};
use crate::runtime::state::KernelRuntimeState;
use crate::session::DEFAULT_LOCAL_USER_ID;
use crate::test_support::TestWorktree;

fn app_control(app: &DaemonApp) -> AppControlService {
    app.app_control_port()
        .as_any()
        .downcast_ref::<AppControlService>()
        .expect("kernel tests attach concrete AppControlService")
        .clone()
}

fn assert_plain_notice(notice: &str) {
    assert!(!notice.trim().is_empty(), "notice must not be empty");
    for forbidden in [
        "/",
        ".sqlite",
        ".pub.lock",
        "harness-staging",
        "app_folder_grants",
        "scheduled_events",
        "StorageUnavailable",
        "FolderGrantStore",
    ] {
        assert!(
            !notice.contains(forbidden),
            "plain user notice must not contain internal token {forbidden:?}: {notice:?}"
        );
    }
}

fn prepare_signed_in_kernel(tag: &str) -> (TestWorktree, DaemonConfig, String, PathBuf, PathBuf) {
    let root = TestWorktree::new(tag);
    let mut config = DaemonConfig::for_tests();
    config.user_config.state.path = Some(root.path().join("kernel/state.db").display().to_string());
    let room_id = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let (session, _) = KernelSessionService::new(&mut app)
            .create_session(root.session_request())
            .unwrap();
        app.config
            .persist_cloud_relay_profile(Some(PersistedCloudRelayProfile {
                user_id: "enrolled-person".into(),
                realm_id: "realm".into(),
                kernel_id: Some(app.config.daemon_id.clone()),
                ..Default::default()
            }))
            .unwrap();
        config = app.config.clone();
        session.id().to_owned()
    };
    let state_path = config.durable_state_path();
    let grants_path = state_path.with_extension("app-folder-grants.sqlite");
    let schedules_path = state_path.with_extension("app-scheduled-events.sqlite");
    (root, config, room_id, grants_path, schedules_path)
}

#[test]
fn row2860_unreadable_app_folder_grants_db_does_not_block_signed_in_start() {
    crate::test_support::isolated_env_test!();
    let (root, config, room_id, grants_path, _) = prepare_signed_in_kernel("r2860-unreadable");
    let corrupt_bytes = b"not a valid sqlite database - row 2860";
    std::fs::write(&grants_path, corrupt_bytes).unwrap();

    let app = DaemonApp::bootstrap(config.clone())
        .expect("row 2860: unreadable grants db must not prevent signed-in startup");
    let room = app.sessions.get_session(&room_id).unwrap();
    assert_eq!(room.owner_user_id(), "enrolled-person");
    assert_eq!(
        std::fs::read(&grants_path).unwrap(),
        corrupt_bytes,
        "corrupt grants db must stay untouched byte for byte on disk"
    );

    let control = app_control(&app);
    let grants = control.folder_grants();
    assert!(grants.is_enrollment_in_progress());
    assert_eq!(
        grants.list_for_installation("enrolled-person", "music-inst"),
        Err(AppRequestErrorCode::StorageUnavailable)
    );
    assert_eq!(
        grants.list_for_installation(DEFAULT_LOCAL_USER_ID, "music-inst"),
        Err(AppRequestErrorCode::StorageUnavailable)
    );
    let notice = control
        .builtin_apps_missing("enrolled-person")
        .expect("Apps notice must explain that folder access is closed");
    assert_plain_notice(&notice);
    assert_eq!(
        std::fs::read(&grants_path).unwrap(),
        corrupt_bytes,
        "failed retries must still leave corrupt grants db untouched"
    );

    // Restoring a healthy grants DB recovers automatically without restart or reinstall.
    let granted_dir = root.path().join("restored-music");
    std::fs::create_dir_all(&granted_dir).unwrap();
    let healthy_copy = root.path().join("healthy-grants.sqlite");
    let grant_id = {
        let seed = AppFolderGrantsControl::new(healthy_copy.clone());
        seed.grant_folder(
            DEFAULT_LOCAL_USER_ID,
            "music-inst",
            None,
            &granted_dir.to_string_lossy(),
            AppFolderAccessMode::ReadOnly,
            1_000,
        )
        .unwrap()
        .grant_id
    };
    std::fs::copy(&healthy_copy, &grants_path).unwrap();

    control.retry_pending_sidecar_enrollments();
    assert!(!grants.has_pending_enrollment());
    assert_eq!(control.builtin_apps_missing("enrolled-person"), None);
    let (local_grants, _) = grants
        .list_for_installation(DEFAULT_LOCAL_USER_ID, "music-inst")
        .unwrap();
    assert!(local_grants.is_empty());
    let (enrolled_grants, _) = grants
        .list_for_installation("enrolled-person", "music-inst")
        .unwrap();
    assert_eq!(enrolled_grants.len(), 1);
    assert_eq!(enrolled_grants[0].grant_id, grant_id);
    grants
        .open_verified_folder("enrolled-person", "music-inst", &grant_id, false)
        .expect("enrolled grant must open after automatic recovery");
    drop(app);

    // A 0-byte empty file on disk must ALSO stay 0 bytes untouched (never overwritten by SQLite).
    let (_root_empty, config_empty, room_empty, grants_empty, _) =
        prepare_signed_in_kernel("r2860-empty-file");
    std::fs::write(&grants_empty, b"").unwrap();
    let app_empty = DaemonApp::bootstrap(config_empty)
        .expect("row 2860: 0-byte grants db must not block signed-in startup");
    assert_eq!(
        app_empty
            .sessions
            .get_session(&room_empty)
            .unwrap()
            .owner_user_id(),
        "enrolled-person"
    );
    assert!(
        std::fs::read(&grants_empty).unwrap().is_empty(),
        "0-byte grants db must stay 0 bytes untouched on disk"
    );
    assert!(app_control(&app_empty)
        .folder_grants()
        .list_for_installation("enrolled-person", "music-inst")
        .is_err());
    assert!(std::fs::read(&grants_empty).unwrap().is_empty());
}

#[test]
fn row2900_file_at_harness_staging_path_does_not_block_signed_in_start() {
    crate::test_support::isolated_env_test!();
    let (root, config, room_id, grants_path, _) = prepare_signed_in_kernel("r2900-staging-file");
    let granted_dir = root.path().join("granted-folder");
    std::fs::create_dir_all(&granted_dir).unwrap();
    let grant_id = {
        let control = AppFolderGrantsControl::new(grants_path.clone());
        control
            .grant_folder(
                DEFAULT_LOCAL_USER_ID,
                "music-inst",
                None,
                &granted_dir.to_string_lossy(),
                AppFolderAccessMode::ReadOnly,
                1_000,
            )
            .unwrap()
            .grant_id
    };
    let staging_path = grants_path.with_extension("harness-staging");
    let _ = std::fs::remove_dir_all(&staging_path);
    let blocker = b"regular file blocking harness staging - row 2900";
    std::fs::write(&staging_path, blocker).unwrap();

    let app = DaemonApp::bootstrap(config.clone())
        .expect("row 2900: file at .harness-staging must not prevent signed-in startup");
    let room = app.sessions.get_session(&room_id).unwrap();
    assert_eq!(room.owner_user_id(), "enrolled-person");
    assert_eq!(
        std::fs::read(&staging_path).unwrap(),
        blocker,
        "blocking file at .harness-staging must remain untouched on disk"
    );

    // Folder grants themselves must already be enrolled and usable.
    let control = app_control(&app);
    let grants = control.folder_grants();
    let (enrolled_grants, _) = grants
        .list_for_installation("enrolled-person", "music-inst")
        .unwrap();
    assert_eq!(enrolled_grants.len(), 1);
    assert_eq!(enrolled_grants[0].grant_id, grant_id);
    grants
        .open_verified_folder("enrolled-person", "music-inst", &grant_id, false)
        .expect("folder grant must work even when harness staging is blocked");

    // On Linux, staging_root is never used, so a regular file at .harness-staging disturbs
    // neither supervisor creation nor launching a helper while staying untouched on disk.
    let supervisor = grants
        .harness_supervisor()
        .expect("harness supervisor must open without touching .harness-staging");
    #[cfg(target_os = "linux")]
    {
        let handle = supervisor
            .launch(HarnessRunRequest {
                owner_id: "enrolled-person".into(),
                installation_id: "music-inst".into(),
                scope: HarnessScope::ApprovedFolders,
                grant_id: Some(grant_id.clone()),
                requires_write: false,
                app_data_dir: None,
                program: PathBuf::from("/bin/sh"),
                args: vec!["-c".into(), "echo ok".into()],
                env: vec![],
            })
            .expect("row 2900: helper launch on Linux must work with a file at .harness-staging");
        let output = supervisor.wait_run(&handle.run_id).unwrap();
        assert_eq!(output.exit_code, Some(0));
    }
    assert_eq!(std::fs::read(&staging_path).unwrap(), blocker);
    assert_eq!(control.builtin_apps_missing("enrolled-person"), None);
}

#[test]
fn row2903_unreadable_app_schedules_db_does_not_block_signed_in_start() {
    crate::test_support::isolated_env_test!();
    let (root, config, room_id, _, schedules_path) =
        prepare_signed_in_kernel("r2903-unreadable-schedules");
    let corrupt_bytes = b"not a valid sqlite database - row 2903";
    std::fs::write(&schedules_path, corrupt_bytes).unwrap();

    let app = DaemonApp::bootstrap(config.clone())
        .expect("row 2903: unreadable app schedules db must not prevent signed-in startup");
    let room = app.sessions.get_session(&room_id).unwrap();
    assert_eq!(room.owner_user_id(), "enrolled-person");
    assert_eq!(
        std::fs::read(&schedules_path).unwrap(),
        corrupt_bytes,
        "corrupt schedules db must stay untouched byte for byte on disk"
    );

    let control = app_control(&app);
    assert!(
        control.scheduled_events().is_err(),
        "schedules store must stay closed while unreadable"
    );
    let notice = control
        .builtin_apps_missing("enrolled-person")
        .expect("Apps notice must explain that App schedules are paused");
    assert_plain_notice(&notice);
    assert_eq!(std::fs::read(&schedules_path).unwrap(), corrupt_bytes);

    // Restoring a healthy schedules DB automatically enrolls pending local schedules.
    let healthy_copy = root.path().join("healthy-schedules.sqlite");
    {
        let seed = ScheduledEventStore::open(&healthy_copy).unwrap();
        seed.set_lifecycle_standing(
            DEFAULT_LOCAL_USER_ID,
            "sched-app",
            LifecycleStanding::Allowed,
            true,
            1_000,
        )
        .unwrap();
        seed.upsert_schedule(
            UpsertScheduleRequest {
                owner_id: DEFAULT_LOCAL_USER_ID.into(),
                installation_id: "sched-app".into(),
                schedule_id: "daily-check".into(),
                event_name: "tick".into(),
                spec: ScheduleSpec::Interval {
                    interval_ms: 60_000,
                },
                enabled: true,
                attestation_ref: None,
            },
            1_000,
        )
        .unwrap();
    }
    std::fs::copy(&healthy_copy, &schedules_path).unwrap();

    let store = control
        .scheduled_events()
        .expect("schedules store must recover automatically once restored");
    assert_eq!(control.builtin_apps_missing("enrolled-person"), None);
    assert!(store
        .list_schedules(DEFAULT_LOCAL_USER_ID, "sched-app")
        .unwrap()
        .is_empty());
    assert_eq!(
        store
            .list_schedules("enrolled-person", "sched-app")
            .unwrap()
            .len(),
        1
    );
    drop(app);

    // A 0-byte empty schedules file must ALSO stay 0 bytes untouched (never overwritten by SQLite).
    let (_root_empty, config_empty, room_empty, _, schedules_empty) =
        prepare_signed_in_kernel("r2903-empty-file");
    std::fs::write(&schedules_empty, b"").unwrap();
    let app_empty = DaemonApp::bootstrap(config_empty)
        .expect("row 2903: 0-byte schedules db must not block signed-in startup");
    assert_eq!(
        app_empty
            .sessions
            .get_session(&room_empty)
            .unwrap()
            .owner_user_id(),
        "enrolled-person"
    );
    assert!(
        std::fs::read(&schedules_empty).unwrap().is_empty(),
        "0-byte schedules db must stay 0 bytes untouched on disk"
    );
    assert!(app_control(&app_empty).scheduled_events().is_err());
    assert!(std::fs::read(&schedules_empty).unwrap().is_empty());
}

#[test]
fn row2905_inaccessible_pub_lock_does_not_block_signed_in_start() {
    crate::test_support::isolated_env_test!();
    let (_root, config, room_id, grants_path, _) =
        prepare_signed_in_kernel("r2905-inaccessible-lock");
    // Healthy existing grants database with nothing owned by `local` to move.
    {
        let _store =
            chariox_app_runtime::folder_grants::FolderGrantStore::open(&grants_path).unwrap();
    }
    let canonical_grants = std::fs::canonicalize(&grants_path).unwrap();
    let mut lock_os = canonical_grants.into_os_string();
    lock_os.push(".pub.lock");
    let lock_path = PathBuf::from(lock_os);
    let _ = std::fs::remove_file(&lock_path);
    // A directory at `.pub.lock` makes `open(..., O_CREAT | O_RDWR)` fail with EISDIR.
    std::fs::create_dir_all(&lock_path).unwrap();

    let app = DaemonApp::bootstrap(config.clone())
        .expect("row 2905: inaccessible .pub.lock must not prevent signed-in startup");
    let room = app.sessions.get_session(&room_id).unwrap();
    assert_eq!(room.owner_user_id(), "enrolled-person");
    assert!(
        lock_path.is_dir(),
        "existing directory at .pub.lock must stay untouched on disk"
    );
    let control = app_control(&app);
    assert!(!control.folder_grants().has_pending_enrollment());
    assert_eq!(control.builtin_apps_missing("enrolled-person"), None);
    drop(app);

    // Now test inaccessible `.pub.lock` when a `local` grant DOES exist to move.
    let (root2, config2, room_id2, grants_path2, _) =
        prepare_signed_in_kernel("r2905-inaccessible-lock-with-grant");
    let granted_dir2 = root2.path().join("granted-folder-2");
    std::fs::create_dir_all(&granted_dir2).unwrap();
    let grant_id2 = {
        let control = AppFolderGrantsControl::new(grants_path2.clone());
        control
            .grant_folder(
                DEFAULT_LOCAL_USER_ID,
                "music-inst",
                None,
                &granted_dir2.to_string_lossy(),
                AppFolderAccessMode::ReadOnly,
                1_000,
            )
            .unwrap()
            .grant_id
    };
    let canonical_grants2 = std::fs::canonicalize(&grants_path2).unwrap();
    let mut lock_os2 = canonical_grants2.into_os_string();
    lock_os2.push(".pub.lock");
    let lock_path2 = PathBuf::from(lock_os2);
    let _ = std::fs::remove_file(&lock_path2);
    std::fs::create_dir_all(&lock_path2).unwrap();

    let app2 = DaemonApp::bootstrap(config2.clone())
        .expect("row 2905: inaccessible .pub.lock with local grants must not fail startup");
    assert_eq!(
        app2.sessions
            .get_session(&room_id2)
            .unwrap()
            .owner_user_id(),
        "enrolled-person"
    );
    assert!(lock_path2.is_dir());
    let control2 = app_control(&app2);
    assert_eq!(
        control2
            .folder_grants()
            .list_for_installation("enrolled-person", "music-inst"),
        Err(AppRequestErrorCode::StorageUnavailable)
    );
    let notice2 = control2
        .builtin_apps_missing("enrolled-person")
        .expect("Apps notice must show when .pub.lock blocks enrollment");
    assert_plain_notice(&notice2);

    std::fs::remove_dir(&lock_path2).unwrap();
    let (enrolled2, _) = control2
        .folder_grants()
        .list_for_installation("enrolled-person", "music-inst")
        .expect("folder grants must recover once blocking .pub.lock directory is removed");
    assert_eq!(enrolled2.len(), 1);
    assert_eq!(enrolled2[0].grant_id, grant_id2);
    assert_eq!(control2.builtin_apps_missing("enrolled-person"), None);
}

#[test]
fn row2905_held_pub_lock_does_not_hang_signed_in_start() {
    crate::test_support::isolated_env_test!();
    let (root, config, room_id, grants_path, _) = prepare_signed_in_kernel("r2905-held-lock");
    let granted_dir = root.path().join("granted-folder");
    std::fs::create_dir_all(&granted_dir).unwrap();
    let grant_id = {
        let control = AppFolderGrantsControl::new(grants_path.clone());
        control
            .grant_folder(
                DEFAULT_LOCAL_USER_ID,
                "music-inst",
                None,
                &granted_dir.to_string_lossy(),
                AppFolderAccessMode::ReadOnly,
                1_000,
            )
            .unwrap()
            .grant_id
    };
    let canonical_grants = std::fs::canonicalize(&grants_path).unwrap();
    let mut lock_os = canonical_grants.into_os_string();
    lock_os.push(".pub.lock");
    let lock_path = PathBuf::from(lock_os);
    let cpath = CString::new(lock_path.as_os_str().as_bytes()).unwrap();
    let raw = unsafe { libc::open(cpath.as_ptr(), libc::O_CREAT | libc::O_RDWR, 0o600) };
    assert!(raw >= 0, "failed to open .pub.lock for test");
    let lock_fd = unsafe { OwnedFd::from_raw_fd(raw) };
    assert_eq!(
        unsafe { libc::flock(lock_fd.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0,
        "test holder must acquire exclusive flock"
    );

    let (tx, rx) = mpsc::channel();
    let cfg = config.clone();
    let started = Instant::now();
    let handle = std::thread::spawn(move || {
        let _ = tx.send(DaemonApp::bootstrap(cfg));
    });
    let outcome = rx.recv_timeout(Duration::from_secs(2));
    let elapsed = started.elapsed();

    let app = match outcome {
        Ok(Ok(app)) => {
            let _ = handle.join();
            app
        }
        Ok(Err(err)) => {
            unsafe {
                let _ = libc::flock(lock_fd.as_raw_fd(), libc::LOCK_UN);
            }
            drop(lock_fd);
            let _ = handle.join();
            panic!("row 2905: held .pub.lock must not fail signed-in startup: {err:?}");
        }
        Err(_) => {
            unsafe {
                let _ = libc::flock(lock_fd.as_raw_fd(), libc::LOCK_UN);
            }
            drop(lock_fd);
            let _ = handle.join();
            panic!(
                "row 2905: DaemonApp::bootstrap hung past 2s ({elapsed:?}) waiting on .pub.lock"
            );
        }
    };

    // While .pub.lock is STILL held: Room opens, folder grants stay closed, plain notice shown.
    let room = app.sessions.get_session(&room_id).unwrap();
    assert_eq!(room.owner_user_id(), "enrolled-person");
    let control = app_control(&app);
    let grants = control.folder_grants();
    assert!(grants.is_enrollment_in_progress());
    assert_eq!(
        grants.list_for_installation(DEFAULT_LOCAL_USER_ID, "music-inst"),
        Err(AppRequestErrorCode::StorageUnavailable)
    );
    assert_eq!(
        grants.list_for_installation("enrolled-person", "music-inst"),
        Err(AppRequestErrorCode::StorageUnavailable)
    );
    assert!(grants
        .open_verified_folder(DEFAULT_LOCAL_USER_ID, "music-inst", &grant_id, false)
        .is_err());
    let notice = control
        .builtin_apps_missing("enrolled-person")
        .expect("Apps notice must explain that folder access is closed while lock is held");
    assert_plain_notice(&notice);

    // Release .pub.lock: next access automatically completes enrollment without restart.
    unsafe {
        let _ = libc::flock(lock_fd.as_raw_fd(), libc::LOCK_UN);
    }
    drop(lock_fd);

    let (enrolled_grants, _) = grants
        .list_for_installation("enrolled-person", "music-inst")
        .expect("folder grants must recover automatically once .pub.lock is released");
    assert_eq!(enrolled_grants.len(), 1);
    assert_eq!(enrolled_grants[0].grant_id, grant_id);
    assert!(!grants.has_pending_enrollment());
    assert_eq!(control.builtin_apps_missing("enrolled-person"), None);
    let (local_grants, _) = grants
        .list_for_installation(DEFAULT_LOCAL_USER_ID, "music-inst")
        .unwrap();
    assert!(local_grants.is_empty());
    grants
        .open_verified_folder("enrolled-person", "music-inst", &grant_id, false)
        .expect("recovered grant must open under enrolled-person");
}

fn lock_pub_lock_exclusive(grants_path: &std::path::Path) -> OwnedFd {
    let canonical = std::fs::canonicalize(grants_path).unwrap();
    let mut lock_os = canonical.into_os_string();
    lock_os.push(".pub.lock");
    let lock_path = PathBuf::from(lock_os);
    let cpath = CString::new(lock_path.as_os_str().as_bytes()).unwrap();
    let raw = unsafe { libc::open(cpath.as_ptr(), libc::O_CREAT | libc::O_RDWR, 0o600) };
    assert!(raw >= 0, "failed to open .pub.lock");
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    assert_eq!(
        unsafe { libc::flock(fd.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0,
        "exclusive flock on .pub.lock must succeed"
    );
    fd
}

fn unlock_pub_lock(fd: OwnedFd) {
    unsafe {
        let _ = libc::flock(fd.as_raw_fd(), libc::LOCK_UN);
    }
    drop(fd);
}

#[test]
fn a_running_helper_survives_a_sign_in_that_has_to_wait() {
    crate::test_support::isolated_env_test!();
    let root = TestWorktree::new("r2905-helper-survives-wait");
    let granted_dir = root.path().join("granted-folder");
    std::fs::create_dir_all(&granted_dir).unwrap();
    let grants_path = root.path().join("kernel/state.app-folder-grants.sqlite");

    // Case (a): helper running with wait_run in flight; live sign-in hits held .pub.lock,
    // lock is released, recovery finishes, and revoking the grant terminates the helper.
    let control = AppFolderGrantsControl::new(grants_path.clone());
    let grant_id = control
        .grant_folder(
            DEFAULT_LOCAL_USER_ID,
            "music-inst",
            None,
            &granted_dir.to_string_lossy(),
            AppFolderAccessMode::ReadOnly,
            1_000,
        )
        .unwrap()
        .grant_id;
    let supervisor = control.harness_supervisor().unwrap();
    let handle = supervisor
        .launch(HarnessRunRequest {
            owner_id: DEFAULT_LOCAL_USER_ID.into(),
            installation_id: "music-inst".into(),
            scope: HarnessScope::ApprovedFolders,
            grant_id: Some(grant_id.clone()),
            requires_write: false,
            app_data_dir: None,
            program: PathBuf::from("/bin/sh"),
            args: vec!["-c".into(), "exec sleep 30".into()],
            env: vec![],
        })
        .unwrap();
    let wait_sup = supervisor.clone();
    let wait_run_id = handle.run_id.clone();
    let (wait_tx, wait_rx) = mpsc::channel();
    let wait_thread = std::thread::spawn(move || {
        let _ = wait_tx.send(wait_sup.wait_run(&wait_run_id));
    });

    let lock_fd = lock_pub_lock_exclusive(&grants_path);
    assert_eq!(
        control.enroll_owner(DEFAULT_LOCAL_USER_ID, "enrolled-person"),
        Err(AppRequestErrorCode::StorageUnavailable)
    );
    assert!(control.has_pending_enrollment());
    assert!(
        wait_rx.recv_timeout(Duration::from_millis(100)).is_err(),
        "helper with wait_run must still be running while sign-in waits on lock"
    );

    unlock_pub_lock(lock_fd);
    control.retry_pending_enrollments();
    assert!(!control.has_pending_enrollment());

    control
        .revoke_grant("enrolled-person", "music-inst", &grant_id)
        .expect("revoking enrolled grant must terminate the running helper");
    let wait_res = wait_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("revoke_grant must end the running helper tracked across lock wait")
        .expect("wait_run must return output after revocation");
    let _ = wait_thread.join();
    assert!(
        wait_res.terminated_by_revocation,
        "helper must be terminated by grant revocation"
    );

    // Case (b): helper running WITHOUT a wait_run; live sign-in hits held .pub.lock,
    // lock is released, and after recovery the helper is still running until stopped.
    let grants_path_b = root.path().join("kernel/state-b.app-folder-grants.sqlite");
    let control_b = AppFolderGrantsControl::new(grants_path_b.clone());
    let grant_id_b = control_b
        .grant_folder(
            DEFAULT_LOCAL_USER_ID,
            "music-inst",
            None,
            &granted_dir.to_string_lossy(),
            AppFolderAccessMode::ReadOnly,
            2_000,
        )
        .unwrap()
        .grant_id;
    let supervisor_b = control_b.harness_supervisor().unwrap();
    let handle_b = supervisor_b
        .launch(HarnessRunRequest {
            owner_id: DEFAULT_LOCAL_USER_ID.into(),
            installation_id: "music-inst".into(),
            scope: HarnessScope::ApprovedFolders,
            grant_id: Some(grant_id_b.clone()),
            requires_write: false,
            app_data_dir: None,
            program: PathBuf::from("/bin/sh"),
            args: vec!["-c".into(), "exec sleep 30".into()],
            env: vec![],
        })
        .unwrap();

    let lock_fd_b = lock_pub_lock_exclusive(&grants_path_b);
    assert_eq!(
        control_b.enroll_owner(DEFAULT_LOCAL_USER_ID, "enrolled-person"),
        Err(AppRequestErrorCode::StorageUnavailable)
    );
    unlock_pub_lock(lock_fd_b);
    control_b.retry_pending_enrollments();
    assert!(!control_b.has_pending_enrollment());

    // Helper must still be alive and tracked by the surviving supervisor after recovery.
    let recovered_sup = control_b.harness_supervisor().unwrap();
    let cancelled = recovered_sup
        .cancel_run(&handle_b.run_id)
        .expect("helper without wait must still be running and tracked after recovery");
    assert!(
        cancelled.signal.is_some() || cancelled.terminated_by_revocation,
        "helper must still have been running until explicitly cancelled: {cancelled:?}"
    );
}

#[test]
fn interrupted_new_sqlite_creation_heals_while_preexisting_empty_file_stays_untouched() {
    let root = TestWorktree::new("start-a-empty-sqlite-cleanup");
    let absent_then_empty = root.path().join("fresh-interrupted.sqlite");
    std::fs::write(&absent_then_empty, b"").unwrap();
    cleanup_empty_new_sqlite_file(&absent_then_empty, false);
    assert!(
        !absent_then_empty.exists(),
        "empty 0-byte file created by our own failed open must be removed so next try succeeds"
    );
    let control = AppFolderGrantsControl::new(absent_then_empty.clone());
    assert!(
        control
            .list_for_installation(DEFAULT_LOCAL_USER_ID, "music-inst")
            .is_ok(),
        "next open after interrupted empty-file cleanup must succeed"
    );

    let preexisting_empty = root.path().join("preexisting-empty.sqlite");
    std::fs::write(&preexisting_empty, b"").unwrap();
    cleanup_empty_new_sqlite_file(&preexisting_empty, true);
    assert!(
        preexisting_empty.exists() && std::fs::read(&preexisting_empty).unwrap().is_empty(),
        "pre-existing 0-byte file must stay untouched on disk"
    );
    let control_existing = AppFolderGrantsControl::new(preexisting_empty.clone());
    assert_eq!(
        control_existing.list_for_installation(DEFAULT_LOCAL_USER_ID, "music-inst"),
        Err(AppRequestErrorCode::StorageUnavailable)
    );
    assert!(
        preexisting_empty.exists() && std::fs::read(&preexisting_empty).unwrap().is_empty(),
        "refused pre-existing 0-byte file must remain 0 bytes untouched"
    );
}

#[tokio::test]
async fn unsigned_in_user_sees_plain_notices_and_periodic_pass_recovers_automatically() {
    let root = TestWorktree::new("start-a-unsigned-periodic");
    let mut config = DaemonConfig::for_tests();
    config.user_config.state.path = Some(root.path().join("kernel/state.db").display().to_string());
    let state_path = config.durable_state_path();
    let grants_path = state_path.with_extension("app-folder-grants.sqlite");
    let schedules_path = state_path.with_extension("app-scheduled-events.sqlite");
    std::fs::create_dir_all(state_path.parent().unwrap()).unwrap();
    std::fs::write(&grants_path, b"corrupt grants db").unwrap();
    std::fs::write(&schedules_path, b"corrupt schedules db").unwrap();

    let app =
        DaemonApp::bootstrap(config).expect("unsigned-in kernel must start with bad sidecars");
    let control = app_control(&app);
    assert_eq!(
        control
            .folder_grants()
            .list_for_installation(DEFAULT_LOCAL_USER_ID, "music-inst"),
        Err(AppRequestErrorCode::StorageUnavailable)
    );
    assert!(control.scheduled_events().is_err());

    let notice = control
        .builtin_apps_missing(DEFAULT_LOCAL_USER_ID)
        .expect("unsigned-in user must see plain notices when sidecars are unreadable");
    assert_plain_notice(&notice);
    assert!(
        notice.contains("incoming App events"),
        "schedules notice must mention incoming App events: {notice:?}"
    );

    // Replace both unreadable files with healthy DBs and let ONLY the periodic pass recover them.
    let healthy_grants = root.path().join("healthy-grants.sqlite");
    {
        let _ =
            chariox_app_runtime::folder_grants::FolderGrantStore::open(&healthy_grants).unwrap();
    }
    let healthy_schedules = root.path().join("healthy-schedules.sqlite");
    {
        let _ = ScheduledEventStore::open(&healthy_schedules).unwrap();
    }
    std::fs::copy(&healthy_grants, &grants_path).unwrap();
    std::fs::copy(&healthy_schedules, &schedules_path).unwrap();

    let runtime = {
        let config = app.config_projection_store();
        let sessions = app.session_state_store();
        let agents = app.agents().clone();
        let attachments = app.attachments().clone();
        let providers = app.providers().clone();
        let tracking = app.provider_process_tracking_store();
        let slices = app.slices();
        let projection = app.session_state_projection_store();
        let runs = app.provider_run_projection_store();
        let history = app.operational_history_store();
        let durable = app.durable_state_store();
        let prompts = app.prompt_state_owner();
        let turns = app.active_turn_store();
        let activity = app.prompt_activity_store();
        let claims = app.prompt_workspace_claim_store();
        let outputs = app.structured_output_record_store();
        let terminal = app.terminal_stream_store();
        let workflow = app.workflow_design_event_store();
        let meta = app.metaagent_event_store();
        let workspace = app.workspace_coordinator();
        KernelRuntimeState::new_with_owned_state(
            Arc::new(tokio::sync::Mutex::new(app)),
            config,
            sessions,
            agents,
            attachments,
            providers,
            tracking,
            slices,
            projection,
            runs,
            history,
            durable,
            prompts,
            turns,
            activity,
            claims,
            outputs,
            terminal,
            workflow,
            meta,
            workspace,
        )
    };
    runtime.schedule_app_maintenance_pump();

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if control
            .builtin_apps_missing(DEFAULT_LOCAL_USER_ID)
            .is_none()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        control.builtin_apps_missing(DEFAULT_LOCAL_USER_ID),
        None,
        "periodic maintenance pass alone must recover both stores and clear notices"
    );
}
