#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use chariox_app_runtime::folder_grants::{CreateFolderGrant, FolderAccessMode, FolderGrantStore};
use chariox_app_runtime::harnesses::{
    HarnessError, HarnessRunRequest, HarnessScope, HarnessSupervisor,
};

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("chariox-hrn-{prefix}-{}-{id}", std::process::id()));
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

fn sh_path() -> PathBuf {
    PathBuf::from("/bin/sh")
}

fn process_exists(pid: u32) -> bool {
    let raw = pid as libc::pid_t;
    if raw <= 1 {
        return false;
    }
    let rc = unsafe { libc::kill(raw, 0) };
    if rc == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

fn live_descendant_pids_in_group(root_pid: u32) -> Vec<u32> {
    #[cfg(target_os = "linux")]
    {
        let mut out = Vec::new();
        let Ok(entries) = fs::read_dir("/proc") else {
            return out;
        };
        for entry in entries.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.parse::<u32>().ok())
            else {
                continue;
            };
            if pid == root_pid || pid <= 1 {
                continue;
            }
            let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
                continue;
            };
            let Some((_, tail)) = stat.rsplit_once(')') else {
                continue;
            };
            let fields: Vec<&str> = tail.split_whitespace().collect();
            let state = fields.first().copied().unwrap_or("");
            if state.starts_with(['Z', 'X', 'x']) {
                continue;
            }
            let pgid = fields.get(2).and_then(|s| s.parse::<u32>().ok());
            if pgid == Some(root_pid) {
                out.push(pid);
            }
        }
        out
    }
    #[cfg(not(target_os = "linux"))]
    {
        let Ok(output) = std::process::Command::new("/bin/ps")
            .args(["-axo", "pid=,pgid=,state="])
            .output()
        else {
            return Vec::new();
        };
        let Ok(text) = String::from_utf8(output.stdout) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for line in text.lines() {
            let mut cols = line.split_whitespace();
            let (Some(p), Some(g), Some(st)) = (cols.next(), cols.next(), cols.next()) else {
                continue;
            };
            if st.starts_with('Z') {
                continue;
            }
            if let (Ok(pid), Ok(pgid)) = (p.parse::<u32>(), g.parse::<u32>()) {
                if pgid == root_pid && pid != root_pid && pid > 1 {
                    out.push(pid);
                }
            }
        }
        out
    }
}

#[test]
fn mode_a_app_data_refuses_folder_grants_and_isolates_from_host_filesystem() {
    let tmp = TempDir::new("mode-a");
    let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
    let app_data = tmp.path().join("app-data");
    let host_secret_dir = tmp.path().join("host-secrets");
    fs::create_dir_all(&app_data).unwrap();
    fs::create_dir_all(&host_secret_dir).unwrap();
    let secret_file = host_secret_dir.join("vault.txt");
    fs::write(&secret_file, b"HOST-SECRET-VALUE").unwrap();

    let grant = grants
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-chat".to_string(),
            label: "Forbidden".to_string(),
            root_path: host_secret_dir.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    let supervisor = HarnessSupervisor::new(grants, tmp.path().join("staging")).unwrap();

    // Passing any grant_id to Mode A (app_data) MUST fail with FORBIDDEN_SCOPE.
    let err = supervisor
        .launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-chat".to_string(),
            scope: HarnessScope::AppData,
            grant_id: Some(grant.grant_id),
            requires_write: false,
            app_data_dir: Some(app_data.clone()),
            program: sh_path(),
            args: vec!["-c".to_string(), "echo bad".to_string()],
            env: vec![],
        })
        .unwrap_err();
    assert_eq!(err.code(), "FORBIDDEN_SCOPE");

    // Valid Mode A run can write inside app_data but CANNOT read or write outside host folders.
    let outside_write = host_secret_dir.join("escape.txt");
    let script = format!(
        "echo ok > ./local.txt && \
         (cat '{}' 2>/dev/null && echo LEAKED || echo BLOCKED_READ) && \
         (echo pwn > '{}' 2>/dev/null && echo LEAKED_WRITE || echo BLOCKED_WRITE)",
        secret_file.display(),
        outside_write.display()
    );
    let handle = supervisor
        .launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-chat".to_string(),
            scope: HarnessScope::AppData,
            grant_id: None,
            requires_write: true,
            app_data_dir: Some(app_data.clone()),
            program: sh_path(),
            args: vec!["-c".to_string(), script],
            env: vec![],
        })
        .unwrap();
    let out = supervisor.wait_run(&handle.run_id).unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.exit_code,
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        stdout.contains("BLOCKED_READ"),
        "expected blocked read, got: {stdout}"
    );
    assert!(
        stdout.contains("BLOCKED_WRITE"),
        "expected blocked write, got: {stdout}"
    );
    assert!(!stdout.contains("HOST-SECRET-VALUE"));
    assert!(!outside_write.exists());
    assert_eq!(
        fs::read_to_string(app_data.join("local.txt"))
            .unwrap()
            .trim(),
        "ok"
    );
}

#[test]
fn mode_b_enforces_read_only_and_persists_read_write_changes() {
    let tmp = TempDir::new("mode-b-rw");
    let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
    let workspace = tmp.path().join("project");
    fs::create_dir_all(&workspace).unwrap();
    fs::write(workspace.join("README.md"), b"hello-project").unwrap();

    let ro = grants
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            label: "Project RO".to_string(),
            root_path: workspace.clone(),
            access_mode: FolderAccessMode::ReadOnly,
        })
        .unwrap();
    let rw = grants
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            label: "Project RW".to_string(),
            root_path: workspace.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    let supervisor = HarnessSupervisor::new(grants, tmp.path().join("staging")).unwrap();

    // Requesting write on a read-only grant fails at admission with READ_ONLY_GRANT.
    let err = supervisor
        .launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            scope: HarnessScope::ApprovedFolders,
            grant_id: Some(ro.grant_id.clone()),
            requires_write: true,
            app_data_dir: None,
            program: sh_path(),
            args: vec!["-c".to_string(), "echo nope".to_string()],
            env: vec![],
        })
        .unwrap_err();
    assert_eq!(err.code(), "READ_ONLY_GRANT");

    // Read-only harness can read README.md, but OS containment blocks writing into the folder.
    let ro_handle = supervisor
        .launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            scope: HarnessScope::ApprovedFolders,
            grant_id: Some(ro.grant_id),
            requires_write: false,
            app_data_dir: None,
            program: sh_path(),
            args: vec![
                "-c".to_string(),
                "cat ./README.md && echo '' && (echo bad > ./ro-fail.txt 2>/dev/null && echo WROTE || echo RO_BLOCKED)".to_string(),
            ],
            env: vec![],
        })
        .unwrap();
    let ro_out = supervisor.wait_run(&ro_handle.run_id).unwrap();
    let ro_stdout = String::from_utf8_lossy(&ro_out.stdout);
    assert!(ro_stdout.contains("hello-project"), "stdout: {ro_stdout}");
    assert!(ro_stdout.contains("RO_BLOCKED"), "stdout: {ro_stdout}");
    assert!(!workspace.join("ro-fail.txt").exists());

    // Read-write harness reads and writes cleanly and persists changes back to workspace.
    let rw_handle = supervisor
        .launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            scope: HarnessScope::ApprovedFolders,
            grant_id: Some(rw.grant_id),
            requires_write: true,
            app_data_dir: None,
            program: sh_path(),
            args: vec![
                "-c".to_string(),
                "cat ./README.md && echo generated-by-harness > ./output.txt".to_string(),
            ],
            env: vec![],
        })
        .unwrap();
    let rw_out = supervisor.wait_run(&rw_handle.run_id).unwrap();
    assert_eq!(
        rw_out.exit_code,
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&rw_out.stderr)
    );
    assert_eq!(
        fs::read_to_string(workspace.join("output.txt"))
            .unwrap()
            .trim(),
        "generated-by-harness"
    );
}

#[test]
fn live_active_harness_revocation_terminates_and_reaps_before_ack() {
    let tmp = TempDir::new("live-revoke");
    let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
    let workspace = tmp.path().join("repo");
    fs::create_dir_all(&workspace).unwrap();

    let grant = grants
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            label: "Repo".to_string(),
            root_path: workspace,
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    let supervisor = HarnessSupervisor::new(grants, tmp.path().join("staging")).unwrap();

    // Launch a long-running harness process (exec sleep so the exact tracked PID sleeps).
    let handle = supervisor
        .launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            scope: HarnessScope::ApprovedFolders,
            grant_id: Some(grant.grant_id.clone()),
            requires_write: true,
            app_data_dir: None,
            program: sh_path(),
            args: vec!["-c".to_string(), "exec sleep 30".to_string()],
            env: vec![],
        })
        .unwrap();
    assert!(process_exists(handle.pid), "harness PID should be alive");

    // Also test concurrent waiter thread blocked in `wait_run` while `revoke_grant` fires.
    let sup_waiter = supervisor.clone();
    let run_id_waiter = handle.run_id.clone();
    let waiter = std::thread::spawn(move || sup_waiter.wait_run(&run_id_waiter));
    std::thread::sleep(Duration::from_millis(60));

    let receipt = supervisor.revoke_grant("owner-1", &grant.grant_id).unwrap();
    assert_eq!(receipt.terminated_runs, 1);
    assert_eq!(receipt.aborted_launches, 0);
    // Process MUST already be dead and reaped BEFORE revoke_grant returns.
    assert!(
        !process_exists(handle.pid),
        "harness PID {} must be dead and reaped before revoke_grant acknowledges",
        handle.pid
    );

    let wait_res = waiter.join().unwrap().unwrap();
    assert!(wait_res.terminated_by_revocation);

    // Any subsequent launch against the revoked grant MUST be refused with GRANT_REVOKED.
    let err = supervisor
        .launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            scope: HarnessScope::ApprovedFolders,
            grant_id: Some(grant.grant_id),
            requires_write: false,
            app_data_dir: None,
            program: sh_path(),
            args: vec!["-c".to_string(), "echo late".to_string()],
            env: vec![],
        })
        .unwrap_err();
    assert_eq!(err.code(), "GRANT_REVOKED");
}

#[test]
fn paused_launch_pre_exec_revocation_race_leaves_zero_workspace_side_effects() {
    let tmp = TempDir::new("pre-exec-race");
    let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
    let workspace = tmp.path().join("repo");
    fs::create_dir_all(&workspace).unwrap();

    let grant = grants
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            label: "Race Repo".to_string(),
            root_path: workspace.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    let supervisor = HarnessSupervisor::new(grants, tmp.path().join("staging")).unwrap();

    // Synchronization gates to pause launch deterministically AFTER grant resolution & fork
    // (stopped at kernel-held pre-exec barrier BEFORE execve) while revoke_grant runs.
    let gate = Arc::new((Mutex::new((false, false)), Condvar::new()));
    let gate_hook = Arc::clone(&gate);
    let sup_launch = supervisor.clone();
    let gid_launch = grant.grant_id.clone();

    let launcher = std::thread::spawn(move || {
        sup_launch.launch_with_pre_exec_hook(
            HarnessRunRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-code".to_string(),
                scope: HarnessScope::ApprovedFolders,
                grant_id: Some(gid_launch),
                requires_write: true,
                app_data_dir: None,
                program: sh_path(),
                args: vec![
                    "-c".to_string(),
                    "echo SIDE_EFFECT > ./sentinel-must-not-exist.txt".to_string(),
                ],
                env: vec![],
            },
            move || {
                let (lock, cv) = &*gate_hook;
                let mut state = lock.lock().unwrap();
                state.0 = true; // Parked at pre-exec barrier!
                cv.notify_all();
                while !state.1 {
                    state = cv.wait(state).unwrap();
                }
            },
        )
    });

    // Wait until launcher has resolved the grant, forked, and parked the child at pre-exec barrier.
    {
        let (lock, cv) = &*gate;
        let mut state = lock.lock().unwrap();
        while !state.0 {
            state = cv.wait(state).unwrap();
        }
    }

    // Start revoke_grant on another thread — it MUST block until the pending pre-exec slot aborts!
    let revoke_done = Arc::new(Mutex::new(false));
    let revoke_done_t = Arc::clone(&revoke_done);
    let sup_revoke = supervisor.clone();
    let gid_revoke = grant.grant_id.clone();
    let revoker = std::thread::spawn(move || {
        let receipt = sup_revoke.revoke_grant("owner-1", &gid_revoke).unwrap();
        *revoke_done_t.lock().unwrap() = true;
        receipt
    });

    // Confirm revoke_grant has entered Revoking and is waiting on the pending pre-exec launch.
    std::thread::sleep(Duration::from_millis(80));
    assert!(
        !*revoke_done.lock().unwrap(),
        "revoke_grant must wait for pending pre-exec launch slot before acknowledging"
    );

    // Release the pre-exec hook: launcher re-acquires per-grant lock, sees Revoking, aborts BEFORE execve!
    {
        let (lock, cv) = &*gate;
        let mut state = lock.lock().unwrap();
        state.1 = true;
        cv.notify_all();
    }

    let launch_res = launcher.join().unwrap();
    let err = launch_res.unwrap_err();
    assert!(
        matches!(err, HarnessError::GrantRevoked),
        "expected GrantRevoked, got {err:?}"
    );

    let receipt = revoker.join().unwrap();
    assert_eq!(receipt.aborted_launches, 1);
    assert_eq!(receipt.terminated_runs, 0);

    // CRITICAL: zero workspace side effects — sentinel file MUST NOT exist!
    assert!(
        !workspace.join("sentinel-must-not-exist.txt").exists(),
        "aborted pre-exec harness must NEVER execute or touch the workspace"
    );
}

#[test]
fn live_rename_and_replace_gives_harness_zero_authority_over_decoy_directory() {
    let tmp = TempDir::new("rename-replace-harness");
    let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
    let granted_path = tmp.path().join("workspace");
    let moved_path = tmp.path().join("workspace-moved");
    fs::create_dir_all(&granted_path).unwrap();
    fs::write(granted_path.join("real.txt"), b"REAL-WORKSPACE-CONTENT").unwrap();

    let grant = grants
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            label: "Object Bound".to_string(),
            root_path: granted_path.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    let supervisor = HarnessSupervisor::new(grants, tmp.path().join("staging")).unwrap();

    // The harness sleeps briefly while the host directory is renamed & replaced with a decoy,
    // then tries to read the decoy at the original host path, write to the decoy at the original
    // host path, and write a file in its own working directory.
    let decoy_secret_path = granted_path.join("decoy.txt");
    let decoy_pwn_path = granted_path.join("pwned-decoy.txt");
    let script = format!(
        "sleep 0.3 && \
         (cat '{}' 2>/dev/null && echo LEAKED_DECOY || echo DECOY_READ_BLOCKED) && \
         (echo pwn > '{}' 2>/dev/null && echo WROTE_DECOY || echo DECOY_WRITE_BLOCKED) && \
         echo harness-output > ./harness-edit.txt",
        decoy_secret_path.display(),
        decoy_pwn_path.display()
    );

    let handle = supervisor
        .launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            scope: HarnessScope::ApprovedFolders,
            grant_id: Some(grant.grant_id.clone()),
            requires_write: true,
            app_data_dir: None,
            program: sh_path(),
            args: vec!["-c".to_string(), script],
            env: vec![],
        })
        .unwrap();

    // Live rename-and-replace while the harness is running!
    std::thread::sleep(Duration::from_millis(60));
    fs::rename(&granted_path, &moved_path).unwrap();
    fs::create_dir_all(&granted_path).unwrap();
    fs::write(&decoy_secret_path, b"DECOY-TOP-SECRET").unwrap();

    let wait_result = supervisor.wait_run(&handle.run_id);

    #[cfg(target_os = "macos")]
    {
        // On macOS, Seatbelt blocked all access to the decoy path AND broker sync-back refused
        // publication with GRANT_IDENTITY_MISMATCH so ZERO bytes reached the decoy!
        let err = wait_result.unwrap_err();
        assert_eq!(
            err.code(),
            "GRANT_IDENTITY_MISMATCH",
            "macOS sync-back must refuse replaced directory with GRANT_IDENTITY_MISMATCH, got {err}"
        );
    }

    #[cfg(target_os = "linux")]
    {
        // On Linux, Landlock pinned the original directory inode, so decoy path access returned
        // EACCES and ./harness-edit.txt stayed strictly inside the moved original inode!
        let out = wait_result.unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("DECOY_READ_BLOCKED"), "stdout: {stdout}");
        assert!(stdout.contains("DECOY_WRITE_BLOCKED"), "stdout: {stdout}");
        assert!(!stdout.contains("DECOY-TOP-SECRET"));
        assert!(moved_path.join("harness-edit.txt").exists());
    }

    // On BOTH macOS and Linux, the decoy directory received ZERO writes!
    assert!(
        !decoy_pwn_path.exists(),
        "harness must never be able to write to the decoy directory"
    );
    assert!(
        !granted_path.join("harness-edit.txt").exists(),
        "decoy directory must receive zero synced or direct edits"
    );

    // Subsequent launch against the renamed-and-replaced grant fails immediately with GRANT_IDENTITY_MISMATCH.
    let err = supervisor
        .launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            scope: HarnessScope::ApprovedFolders,
            grant_id: Some(grant.grant_id),
            requires_write: false,
            app_data_dir: None,
            program: sh_path(),
            args: vec!["-c".to_string(), "echo second".to_string()],
            env: vec![],
        })
        .unwrap_err();
    assert_eq!(err.code(), "GRANT_IDENTITY_MISMATCH");
}

#[test]
fn terminate_installation_cleans_up_active_harnesses() {
    let tmp = TempDir::new("term-inst");
    let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
    let app_data = tmp.path().join("app-data");
    fs::create_dir_all(&app_data).unwrap();

    let supervisor = HarnessSupervisor::new(grants, tmp.path().join("staging")).unwrap();
    let handle = supervisor
        .launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-swap".to_string(),
            scope: HarnessScope::AppData,
            grant_id: None,
            requires_write: false,
            app_data_dir: Some(app_data),
            program: sh_path(),
            args: vec!["-c".to_string(), "exec sleep 30".to_string()],
            env: vec![],
        })
        .unwrap();
    assert!(process_exists(handle.pid));

    let terminated = supervisor
        .terminate_installation("owner-1", "inst-swap")
        .unwrap();
    assert_eq!(terminated, 1);
    assert!(!process_exists(handle.pid));
}

#[test]
fn live_revocation_terminates_child_and_grandchild_and_does_not_hang_on_inherited_pipes() {
    let tmp = TempDir::new("grandchild-revoke");
    let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
    let workspace = tmp.path().join("repo");
    fs::create_dir_all(&workspace).unwrap();

    let grant = grants
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            label: "Repo Tree".to_string(),
            root_path: workspace,
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    let supervisor = HarnessSupervisor::new(grants, tmp.path().join("staging")).unwrap();

    // Spawn a shell that forks a nested long-lived grandchild (`sh -> sh -> sleep 30`)
    // retaining stdout/stderr pipes.
    let handle = supervisor
        .launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            scope: HarnessScope::ApprovedFolders,
            grant_id: Some(grant.grant_id.clone()),
            requires_write: true,
            app_data_dir: None,
            program: sh_path(),
            args: vec![
                "-c".to_string(),
                "/bin/sh -c 'sleep 30 & wait' & wait".to_string(),
            ],
            env: vec![],
        })
        .unwrap();

    // Wait briefly until the nested descendant processes have spawned inside the harness domain.
    let mut descendants = Vec::new();
    for _ in 0..50 {
        descendants = live_descendant_pids_in_group(handle.pid);
        if descendants.len() >= 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(
        !descendants.is_empty(),
        "expected child/grandchild subprocesses in process group {}, found none",
        handle.pid
    );
    assert!(process_exists(handle.pid));

    // Concurrently run `wait_run` to prove inherited stdout/stderr pipes cannot hang teardown.
    let sup_waiter = supervisor.clone();
    let run_id_waiter = handle.run_id.clone();
    let waiter = std::thread::spawn(move || sup_waiter.wait_run(&run_id_waiter));
    std::thread::sleep(Duration::from_millis(60));

    let receipt = supervisor.revoke_grant("owner-1", &grant.grant_id).unwrap();
    assert_eq!(receipt.terminated_runs, 1);

    // BOTH direct child AND every grandchild MUST be dead BEFORE revoke_grant returns.
    assert!(
        !process_exists(handle.pid),
        "direct child PID {} still alive after revoke ack",
        handle.pid
    );
    for desc_pid in &descendants {
        assert!(
            !process_exists(*desc_pid),
            "descendant PID {desc_pid} outlived revoke_grant acknowledgement"
        );
    }
    assert!(
        live_descendant_pids_in_group(handle.pid).is_empty(),
        "no process in group {} may survive revocation",
        handle.pid
    );

    let wait_out = waiter.join().unwrap().unwrap();
    assert!(wait_out.terminated_by_revocation);

    // Also verify a direct child that exits immediately while leaving a background grandchild
    // holding stdout open does NOT hang `wait_run` and terminates the orphan grandchild.
    let app_data = tmp.path().join("app-data-pipe");
    fs::create_dir_all(&app_data).unwrap();
    let start = std::time::Instant::now();
    let pipe_handle = supervisor
        .launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-pipe".to_string(),
            scope: HarnessScope::AppData,
            grant_id: None,
            requires_write: false,
            app_data_dir: Some(app_data),
            program: sh_path(),
            args: vec!["-c".to_string(), "sleep 30 & echo done".to_string()],
            env: vec![],
        })
        .unwrap();
    let pipe_out = supervisor.wait_run(&pipe_handle.run_id).unwrap();
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "wait_run hung on background grandchild retaining stdout pipe ({:?})",
        start.elapsed()
    );
    assert_eq!(String::from_utf8_lossy(&pipe_out.stdout).trim(), "done");
    assert!(
        live_descendant_pids_in_group(pipe_handle.pid).is_empty(),
        "orphan background grandchild must be terminated before wait_run returns"
    );
}

#[test]
fn post_registration_pre_barrier_revocation_aborts_parked_child_before_exec() {
    let tmp = TempDir::new("post-register-race");
    let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
    let workspace = tmp.path().join("repo");
    fs::create_dir_all(&workspace).unwrap();

    let grant = grants
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            label: "Post Register Race".to_string(),
            root_path: workspace.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    let supervisor = HarnessSupervisor::new(grants, tmp.path().join("staging")).unwrap();

    // Pause launcher AFTER active_run_ids registration & grant-lock release,
    // right BEFORE releasing the pre-`exec` barrier.
    let gate = Arc::new((Mutex::new((false, false)), Condvar::new()));
    let gate_hook = Arc::clone(&gate);
    let sup_launch = supervisor.clone();
    let gid_launch = grant.grant_id.clone();

    let launcher = std::thread::spawn(move || {
        sup_launch.launch_with_hooks(
            HarnessRunRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-code".to_string(),
                scope: HarnessScope::ApprovedFolders,
                grant_id: Some(gid_launch),
                requires_write: true,
                app_data_dir: None,
                program: sh_path(),
                args: vec![
                    "-c".to_string(),
                    "echo LATE_EXEC > ./sentinel-post-register.txt".to_string(),
                ],
                env: vec![],
            },
            || {},
            move || {
                let (lock, cv) = &*gate_hook;
                let mut state = lock.lock().unwrap();
                state.0 = true;
                cv.notify_all();
                while !state.1 {
                    state = cv.wait(state).unwrap();
                }
            },
        )
    });

    // Wait until launcher has registered the run and dropped the grant lock, but NOT released barrier.
    {
        let (lock, cv) = &*gate;
        let mut state = lock.lock().unwrap();
        while !state.0 {
            state = cv.wait(state).unwrap();
        }
    }

    // Revoke while launcher is stalled post-registration / pre-barrier.
    // Revocation MUST take ownership of the parked child, abort it before execve, and acknowledge.
    let receipt = supervisor.revoke_grant("owner-1", &grant.grant_id).unwrap();
    assert_eq!(receipt.aborted_launches, 1);
    assert_eq!(receipt.terminated_runs, 0);

    // Now let the stalled launcher resume — it MUST see GrantRevoked and never exec.
    {
        let (lock, cv) = &*gate;
        let mut state = lock.lock().unwrap();
        state.1 = true;
        cv.notify_all();
    }

    let err = launcher.join().unwrap().unwrap_err();
    assert!(
        matches!(err, HarnessError::GrantRevoked),
        "expected GrantRevoked after post-register revocation, got {err:?}"
    );
    assert!(
        !workspace.join("sentinel-post-register.txt").exists(),
        "post-registration stalled launch must NEVER execute after revocation"
    );
}

#[test]
fn wrong_owner_revocation_leaves_active_grant_intact_and_concurrent_revokers_wait() {
    let tmp = TempDir::new("auth-and-concurrent-revoke");
    let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
    let workspace = tmp.path().join("repo");
    fs::create_dir_all(&workspace).unwrap();

    let grant = grants
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            label: "Auth Test".to_string(),
            root_path: workspace.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    let supervisor = HarnessSupervisor::new(grants, tmp.path().join("staging")).unwrap();

    // Wrong-owner revocation MUST fail with GRANT_NOT_FOUND and leave the grant Active!
    let err = supervisor
        .revoke_grant("attacker-owner", &grant.grant_id)
        .unwrap_err();
    assert_eq!(err.code(), "GRANT_NOT_FOUND");

    // Launching against the grant immediately after the unauthorized attempt MUST succeed.
    let ok_handle = supervisor
        .launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            scope: HarnessScope::ApprovedFolders,
            grant_id: Some(grant.grant_id.clone()),
            requires_write: true,
            app_data_dir: None,
            program: sh_path(),
            args: vec!["-c".to_string(), "echo still-active".to_string()],
            env: vec![],
        })
        .unwrap();
    let ok_out = supervisor.wait_run(&ok_handle.run_id).unwrap();
    assert_eq!(
        String::from_utf8_lossy(&ok_out.stdout).trim(),
        "still-active"
    );

    // Now test two concurrent authorized revokers while a SIGTERM-ignoring harness runs
    // (taking the full grace period before SIGKILL). Revoker 2 MUST wait until teardown finishes!
    let stubborn = supervisor
        .launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            scope: HarnessScope::ApprovedFolders,
            grant_id: Some(grant.grant_id.clone()),
            requires_write: false,
            app_data_dir: None,
            program: sh_path(),
            args: vec!["-c".to_string(), "trap '' TERM; sleep 30".to_string()],
            env: vec![],
        })
        .unwrap();
    // Give shell time to install its SIGTERM trap.
    std::thread::sleep(Duration::from_millis(80));
    assert!(process_exists(stubborn.pid));

    let sup1 = supervisor.clone();
    let gid1 = grant.grant_id.clone();
    let revoker1 = std::thread::spawn(move || sup1.revoke_grant("owner-1", &gid1).unwrap());

    // Wait briefly so revoker1 enters Revoking and starts the SIGTERM grace period.
    std::thread::sleep(Duration::from_millis(80));

    let sup2 = supervisor.clone();
    let gid2 = grant.grant_id.clone();
    let stubborn_pid = stubborn.pid;
    let revoker2 = std::thread::spawn(move || {
        let receipt = sup2.revoke_grant("owner-1", &gid2).unwrap();
        let still_alive_at_ack = process_exists(stubborn_pid);
        (receipt, still_alive_at_ack)
    });

    let receipt1 = revoker1.join().unwrap();
    let (_receipt2, alive_at_revoker2_ack) = revoker2.join().unwrap();
    assert_eq!(receipt1.terminated_runs, 1);
    assert!(
        !alive_at_revoker2_ack,
        "concurrent revoker 2 acknowledged while harness PID {stubborn_pid} was still alive"
    );
    assert!(!process_exists(stubborn.pid));
}

#[cfg(target_os = "macos")]
#[test]
fn macos_sync_back_detects_concurrent_host_edit_and_preserves_staging_for_recovery() {
    let tmp = TempDir::new("macos-conflict");
    let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
    let workspace = tmp.path().join("notes");
    fs::create_dir_all(&workspace).unwrap();
    fs::write(workspace.join("doc.md"), b"v1-original").unwrap();
    fs::write(workspace.join("delete-me.md"), b"v1-delete-target").unwrap();

    let grant = grants
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            label: "Conflict Notes".to_string(),
            root_path: workspace.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    let supervisor = HarnessSupervisor::new(grants, tmp.path().join("staging")).unwrap();

    // Part 1: harness modifies doc.md while host concurrently edits doc.md.
    let handle = supervisor
        .launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            scope: HarnessScope::ApprovedFolders,
            grant_id: Some(grant.grant_id.clone()),
            requires_write: true,
            app_data_dir: None,
            program: sh_path(),
            args: vec![
                "-c".to_string(),
                "sleep 0.25 && printf 'v2-harness-edit' > ./doc.md".to_string(),
            ],
            env: vec![],
        })
        .unwrap();

    std::thread::sleep(Duration::from_millis(60));
    fs::write(workspace.join("doc.md"), b"v2-host-user-edit").unwrap();

    let err = supervisor.wait_run(&handle.run_id).unwrap_err();
    assert_eq!(err.code(), "SYNC_BACK_CONFLICT");
    let HarnessError::SyncBackConflict {
        conflicted_paths,
        preserved_staging_dir,
        host_recovery_path,
        published,
    } = err
    else {
        panic!("expected SyncBackConflict, got {err:?}");
    };
    assert_eq!(conflicted_paths, vec!["doc.md".to_string()]);
    assert!(host_recovery_path.is_none());
    assert!(!published);
    // Host user's concurrent edit MUST NOT be overwritten!
    assert_eq!(
        fs::read(workspace.join("doc.md")).unwrap(),
        b"v2-host-user-edit"
    );
    // Harness staging result MUST be preserved for recovery!
    assert_eq!(
        fs::read(preserved_staging_dir.join("doc.md")).unwrap(),
        b"v2-harness-edit"
    );

    // Part 2: harness deletes delete-me.md while host concurrently modifies delete-me.md.
    let handle2 = supervisor
        .launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            scope: HarnessScope::ApprovedFolders,
            grant_id: Some(grant.grant_id),
            requires_write: true,
            app_data_dir: None,
            program: sh_path(),
            args: vec![
                "-c".to_string(),
                "sleep 0.25 && rm ./delete-me.md".to_string(),
            ],
            env: vec![],
        })
        .unwrap();

    std::thread::sleep(Duration::from_millis(60));
    fs::write(workspace.join("delete-me.md"), b"v2-host-kept-this").unwrap();

    let err2 = supervisor.wait_run(&handle2.run_id).unwrap_err();
    assert_eq!(err2.code(), "SYNC_BACK_CONFLICT");
    assert_eq!(
        fs::read(workspace.join("delete-me.md")).unwrap(),
        b"v2-host-kept-this"
    );
}

#[test]
fn registered_parked_launch_cannot_exec_while_revocation_drains_second_pending_launch() {
    let tmp = TempDir::new("double-parked-race");
    let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
    let workspace = tmp.path().join("repo");
    fs::create_dir_all(&workspace).unwrap();

    let grant = grants
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            label: "Double Parked Race".to_string(),
            root_path: workspace.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    let supervisor = HarnessSupervisor::new(grants, tmp.path().join("staging")).unwrap();

    // Launcher 1: registers its ParkedHarness under the grant slot, drops the grant lock,
    // and pauses in `post_register_hook` right before `release_parked_exec()`.
    let gate1 = Arc::new((Mutex::new((false, false)), Condvar::new()));
    let gate1_hook = Arc::clone(&gate1);
    let sup1 = supervisor.clone();
    let gid1 = grant.grant_id.clone();
    let launcher1 = std::thread::spawn(move || {
        sup1.launch_with_hooks(
            HarnessRunRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-code".to_string(),
                scope: HarnessScope::ApprovedFolders,
                grant_id: Some(gid1),
                requires_write: true,
                app_data_dir: None,
                program: sh_path(),
                args: vec![
                    "-c".to_string(),
                    "echo MUST_NOT_EXEC_1 > ./sentinel-1.txt".to_string(),
                ],
                env: vec![],
            },
            || {},
            move || {
                let (lock, cv) = &*gate1_hook;
                let mut state = lock.lock().unwrap();
                state.0 = true;
                cv.notify_all();
                while !state.1 {
                    state = cv.wait(state).unwrap();
                }
            },
        )
    });

    // Wait until Launcher 1 is registered and parked right before barrier release.
    {
        let (lock, cv) = &*gate1;
        let mut state = lock.lock().unwrap();
        while !state.0 {
            state = cv.wait(state).unwrap();
        }
    }

    // Launcher 2: pauses in `pre_exec_hook` while holding `pending_launches == 1`.
    let gate2 = Arc::new((Mutex::new((false, false)), Condvar::new()));
    let gate2_hook = Arc::clone(&gate2);
    let sup2 = supervisor.clone();
    let gid2 = grant.grant_id.clone();
    let launcher2 = std::thread::spawn(move || {
        sup2.launch_with_pre_exec_hook(
            HarnessRunRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-code".to_string(),
                scope: HarnessScope::ApprovedFolders,
                grant_id: Some(gid2),
                requires_write: true,
                app_data_dir: None,
                program: sh_path(),
                args: vec![
                    "-c".to_string(),
                    "echo MUST_NOT_EXEC_2 > ./sentinel-2.txt".to_string(),
                ],
                env: vec![],
            },
            move || {
                let (lock, cv) = &*gate2_hook;
                let mut state = lock.lock().unwrap();
                state.0 = true;
                cv.notify_all();
                while !state.1 {
                    state = cv.wait(state).unwrap();
                }
            },
        )
    });

    // Wait until Launcher 2 is parked in `pre_exec_hook`.
    {
        let (lock, cv) = &*gate2;
        let mut state = lock.lock().unwrap();
        while !state.0 {
            state = cv.wait(state).unwrap();
        }
    }

    // Start revoker: it commits durable revocation in SQLite, transitions to Revoking,
    // immediately marks Launcher 1 revoked, and blocks waiting for Launcher 2 to drain!
    let revoke_done = Arc::new(Mutex::new(false));
    let revoke_done_t = Arc::clone(&revoke_done);
    let sup_rev = supervisor.clone();
    let gid_rev = grant.grant_id.clone();
    let revoker = std::thread::spawn(move || {
        let receipt = sup_rev.revoke_grant("owner-1", &gid_rev).unwrap();
        *revoke_done_t.lock().unwrap() = true;
        receipt
    });

    // Wait until durable revocation has committed in SQLite while revoker is still waiting on Launcher 2.
    for _ in 0..50 {
        let status = supervisor
            .grants()
            .get_record(&grant.grant_id)
            .unwrap()
            .status;
        if status == chariox_app_runtime::folder_grants::FolderGrantStatus::Revoked {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        supervisor
            .grants()
            .get_record(&grant.grant_id)
            .unwrap()
            .status,
        chariox_app_runtime::folder_grants::FolderGrantStatus::Revoked
    );
    assert!(
        !*revoke_done.lock().unwrap(),
        "revoker must still be draining Launcher 2's pending launch slot"
    );

    // NOW resume Launcher 1 while revoker is still blocked draining Launcher 2!
    // Launcher 1 MUST fail with GrantRevoked and NEVER execute `execve`!
    {
        let (lock, cv) = &*gate1;
        let mut state = lock.lock().unwrap();
        state.1 = true;
        cv.notify_all();
    }
    let err1 = launcher1.join().unwrap().unwrap_err();
    assert!(
        matches!(err1, HarnessError::GrantRevoked),
        "Launcher 1 resumed during revocation drain must abort with GrantRevoked, got {err1:?}"
    );
    assert!(
        !workspace.join("sentinel-1.txt").exists(),
        "Launcher 1 must NEVER exec or write after durable revocation committed"
    );

    // Now release Launcher 2 and verify both launches are accounted as aborted before exec.
    {
        let (lock, cv) = &*gate2;
        let mut state = lock.lock().unwrap();
        state.1 = true;
        cv.notify_all();
    }
    let err2 = launcher2.join().unwrap().unwrap_err();
    assert!(
        matches!(err2, HarnessError::GrantRevoked),
        "Launcher 2 must abort with GrantRevoked, got {err2:?}"
    );
    let receipt = revoker.join().unwrap();
    assert_eq!(receipt.aborted_launches, 2);
    assert_eq!(receipt.terminated_runs, 0);
    assert!(!workspace.join("sentinel-1.txt").exists());
    assert!(!workspace.join("sentinel-2.txt").exists());
}

#[test]
fn detached_setsid_double_fork_grandchild_holding_stdout_is_terminated_by_revocation_and_wait() {
    let tmp = TempDir::new("setsid-double-fork");
    let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
    let workspace = tmp.path().join("repo");
    fs::create_dir_all(&workspace).unwrap();
    let staging_root = tmp.path().join("staging");

    let grant = grants
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            label: "Detached Grandchild".to_string(),
            root_path: workspace.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    let supervisor = HarnessSupervisor::new(grants, staging_root.clone()).unwrap();

    // Part 1 (Mode B live revocation): spawn a process that double-forks + calls `setsid()`
    // so the grandchild gets a brand-new session/pgid and reparents away from the original
    // parent, while keeping stdout FD 1 open and sleeping for 60s.
    let perl_script = concat!(
        "use POSIX qw(setsid); ",
        "my $p = fork(); die unless defined $p; ",
        "if ($p == 0) { ",
        "  setsid(); ",
        "  my $g = fork(); die unless defined $g; ",
        "  if ($g == 0) { ",
        "    open my $fh, '>', 'detached.pid' or die; ",
        "    print $fh $$; close $fh; ",
        "    exec '/bin/sleep', '60'; ",
        "  } ",
        "  exit 0; ",
        "} ",
        "sleep 60;"
    );

    let handle = supervisor
        .launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            scope: HarnessScope::ApprovedFolders,
            grant_id: Some(grant.grant_id.clone()),
            requires_write: true,
            app_data_dir: None,
            program: PathBuf::from("/usr/bin/perl"),
            args: vec!["-e".to_string(), perl_script.to_string()],
            env: vec![],
        })
        .unwrap();

    // Locate `detached.pid` inside the live workspace (Linux direct, macOS staging dir).
    #[cfg(target_os = "macos")]
    let pid_file = staging_root.join(&handle.run_id).join("detached.pid");
    #[cfg(not(target_os = "macos"))]
    let pid_file = workspace.join("detached.pid");

    let mut detached_pid: Option<u32> = None;
    for _ in 0..80 {
        if let Ok(raw) = fs::read_to_string(&pid_file) {
            if let Ok(pid) = raw.trim().parse::<u32>() {
                detached_pid = Some(pid);
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let detached_pid = detached_pid.expect("detached setsid grandchild must write its PID");
    assert!(
        process_exists(detached_pid),
        "detached grandchild PID {detached_pid} should be alive before revocation"
    );

    let sup_waiter = supervisor.clone();
    let run_id_waiter = handle.run_id.clone();
    let waiter = std::thread::spawn(move || sup_waiter.wait_run(&run_id_waiter));
    std::thread::sleep(Duration::from_millis(60));

    let started = std::time::Instant::now();
    let receipt = supervisor.revoke_grant("owner-1", &grant.grant_id).unwrap();
    assert_eq!(receipt.terminated_runs, 1);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "revoke_grant took too long ({:?}) on detached grandchild holding stdout",
        started.elapsed()
    );
    assert!(
        !process_exists(handle.pid),
        "root harness PID {} survived revocation",
        handle.pid
    );
    assert!(
        !process_exists(detached_pid),
        "detached setsid/double-fork grandchild PID {detached_pid} survived revocation!"
    );

    let wait_out = waiter.join().unwrap().unwrap();
    assert!(wait_out.terminated_by_revocation);

    // Part 2 (Direct child exits immediately while leaving a `setsid()` + double-forked
    // grandchild holding stdout open): `wait_run` MUST terminate the detached grandchild
    // and return promptly without hanging on the inherited stdout pipe!
    let app_data = tmp.path().join("app-data-detached");
    fs::create_dir_all(&app_data).unwrap();
    let perl_exit_script = concat!(
        "use POSIX qw(setsid); ",
        "my $p = fork(); die unless defined $p; ",
        "if ($p == 0) { ",
        "  setsid(); ",
        "  my $g = fork(); die unless defined $g; ",
        "  if ($g == 0) { ",
        "    open my $fh, '>', 'orphan.pid' or die; ",
        "    print $fh $$; close $fh; ",
        "    exec '/bin/sleep', '60'; ",
        "  } ",
        "  exit 0; ",
        "} ",
        "select(undef, undef, undef, 0.15); ",
        "print \"fast-exit\\n\"; ",
        "exit 0;"
    );

    let start2 = std::time::Instant::now();
    let handle2 = supervisor
        .launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-detached".to_string(),
            scope: HarnessScope::AppData,
            grant_id: None,
            requires_write: false,
            app_data_dir: Some(app_data.clone()),
            program: PathBuf::from("/usr/bin/perl"),
            args: vec!["-e".to_string(), perl_exit_script.to_string()],
            env: vec![],
        })
        .unwrap();

    let out2 = supervisor.wait_run(&handle2.run_id).unwrap();
    assert!(
        start2.elapsed() < Duration::from_secs(5),
        "wait_run hung on detached setsid grandchild holding stdout ({:?})",
        start2.elapsed()
    );
    assert_eq!(String::from_utf8_lossy(&out2.stdout).trim(), "fast-exit");
    let orphan_pid: u32 = fs::read_to_string(app_data.join("orphan.pid"))
        .expect("orphan grandchild wrote its PID")
        .trim()
        .parse()
        .unwrap();
    assert!(
        !process_exists(orphan_pid),
        "detached orphan PID {orphan_pid} survived wait_run!"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn cancel_run_while_wait_run_owns_process_never_syncs_staged_edits() {
    let tmp = TempDir::new("cancel-vs-wait-sync");
    let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
    let workspace = tmp.path().join("notes");
    let staging_root = tmp.path().join("staging");
    fs::create_dir_all(&workspace).unwrap();
    fs::write(workspace.join("existing.txt"), b"original-host-content").unwrap();

    let grant = grants
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            label: "Cancel Fence".to_string(),
            root_path: workspace.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    let supervisor = HarnessSupervisor::new(grants, staging_root.clone()).unwrap();

    // Harness writes edits inside its private staging directory, then stays alive waiting.
    let handle = supervisor
        .launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            scope: HarnessScope::ApprovedFolders,
            grant_id: Some(grant.grant_id),
            requires_write: true,
            app_data_dir: None,
            program: sh_path(),
            args: vec![
                "-c".to_string(),
                "printf 'staged-new' > ./staged-cancelled.txt && \
                 printf 'staged-overwrite' > ./existing.txt && \
                 exec sleep 30"
                    .to_string(),
            ],
            env: vec![],
        })
        .unwrap();

    // Wait until staged edits definitely exist in the run's staging directory.
    let staged_new = staging_root
        .join(&handle.run_id)
        .join("staged-cancelled.txt");
    for _ in 0..80 {
        if staged_new.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(
        staged_new.exists(),
        "harness must have written staged edits before wait_run + cancel_run"
    );

    // Start `wait_run` so it takes ownership of `process` and `workspace` (`WaitingForReap`).
    let sup_waiter = supervisor.clone();
    let run_id_waiter = handle.run_id.clone();
    let waiter = std::thread::spawn(move || sup_waiter.wait_run(&run_id_waiter));
    std::thread::sleep(Duration::from_millis(80));

    // Cancel the run while `wait_run` owns the child!
    let cancel_out = supervisor.cancel_run(&handle.run_id).unwrap();
    let wait_out = waiter.join().unwrap().unwrap();

    assert!(
        !cancel_out.workspace_synced,
        "cancel_run must report workspace_synced == false"
    );
    assert!(
        !wait_out.workspace_synced,
        "wait_run must NEVER sync staged edits from a cancelled run"
    );
    assert!(
        !workspace.join("staged-cancelled.txt").exists(),
        "cancelled run's newly staged file must NOT be synced to host folder"
    );
    assert_eq!(
        fs::read(workspace.join("existing.txt")).unwrap(),
        b"original-host-content",
        "cancelled run's staged overwrite must NOT be synced to host folder"
    );
    assert!(
        !staging_root.join(&handle.run_id).exists(),
        "cancelled run's staging directory must be cleaned up"
    );
}

#[test]
fn cancel_run_racing_at_publishing_boundary_reports_actual_workspace_synced() {
    let tmp = TempDir::new("cancel-vs-publishing");
    let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
    let workspace = tmp.path().join("notes");
    let staging_root = tmp.path().join("staging");
    fs::create_dir_all(&workspace).unwrap();
    fs::write(workspace.join("note.txt"), b"initial").unwrap();

    let grant = grants
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            label: "Publish Race".to_string(),
            root_path: workspace.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    let supervisor = HarnessSupervisor::new(grants, staging_root).unwrap();
    let handle = supervisor
        .launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            scope: HarnessScope::ApprovedFolders,
            grant_id: Some(grant.grant_id),
            requires_write: true,
            app_data_dir: None,
            program: sh_path(),
            args: vec![
                "-c".to_string(),
                "printf 'published-edit' > ./note.txt".to_string(),
            ],
            env: vec![],
        })
        .unwrap();

    let entered_publishing = Arc::new((Mutex::new(false), Condvar::new()));
    let release_publishing = Arc::new((Mutex::new(false), Condvar::new()));
    let entered_t = Arc::clone(&entered_publishing);
    let release_t = Arc::clone(&release_publishing);
    let sup_waiter = supervisor.clone();
    let run_id_waiter = handle.run_id.clone();

    let waiter = std::thread::spawn(move || {
        sup_waiter.wait_run_with_publish_hook(&run_id_waiter, move || {
            {
                let (lock, cv) = &*entered_t;
                *lock.lock().unwrap() = true;
                cv.notify_all();
            }
            let (lock, cv) = &*release_t;
            let mut go = lock.lock().unwrap();
            while !*go {
                go = cv.wait(go).unwrap();
            }
        })
    });

    // Wait until `wait_run` has transitioned into `Publishing` right before sync-back.
    {
        let (lock, cv) = &*entered_publishing;
        let mut entered = lock.lock().unwrap();
        while !*entered {
            entered = cv.wait(entered).unwrap();
        }
    }

    // Call `cancel_run` while `wait_run` is inside `Publishing`.
    let sup_canceller = supervisor.clone();
    let run_id_canceller = handle.run_id.clone();
    let cancel_done = Arc::new(AtomicBool::new(false));
    let cancel_done_t = Arc::clone(&cancel_done);
    let canceller = std::thread::spawn(move || {
        let res = sup_canceller.cancel_run(&run_id_canceller);
        cancel_done_t.store(true, Ordering::SeqCst);
        res
    });

    // `cancel_run` must wait on `Publishing` instead of immediately returning `workspace_synced: false`.
    std::thread::sleep(Duration::from_millis(80));
    assert!(
        !cancel_done.load(Ordering::SeqCst),
        "cancel_run must wait for in-flight Publishing instead of returning early"
    );

    // Let publication finish.
    {
        let (lock, cv) = &*release_publishing;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }

    let wait_out = waiter.join().unwrap().unwrap();
    let cancel_out = canceller.join().unwrap().unwrap();

    assert_eq!(
        fs::read(workspace.join("note.txt")).unwrap(),
        b"published-edit",
        "workspace edit must be published to host"
    );
    assert_eq!(
        cancel_out.workspace_synced, wait_out.workspace_synced,
        "cancel_run racing with Publishing must report the actual workspace_synced outcome"
    );
    #[cfg(target_os = "macos")]
    assert!(
        cancel_out.workspace_synced,
        "on macOS sync-back, cancel_run losing to Publishing must report workspace_synced == true"
    );
}

#[test]
fn unrelated_process_with_cwd_in_staging_is_never_signalled_on_teardown() {
    let tmp = TempDir::new("unrelated-cwd-safe");
    let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
    let workspace = tmp.path().join("workspace");
    let staging_root = tmp.path().join("staging");
    fs::create_dir_all(&workspace).unwrap();
    fs::create_dir_all(&staging_root).unwrap();

    let grant = grants
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            label: "Unrelated CWD".to_string(),
            root_path: workspace.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    let supervisor = HarnessSupervisor::new(grants, staging_root.clone()).unwrap();
    let handle = supervisor
        .launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            scope: HarnessScope::ApprovedFolders,
            grant_id: Some(grant.grant_id.clone()),
            requires_write: true,
            app_data_dir: None,
            program: sh_path(),
            args: vec!["-c".to_string(), "exec sleep 30".to_string()],
            env: vec![],
        })
        .unwrap();

    // Choose the run's staging dir on macOS (or staging_root on Linux) as the CWD of an
    // completely unrelated process (simulating an owner's terminal/editor inspecting staging).
    let unrelated_cwd = if staging_root.join(&handle.run_id).is_dir() {
        staging_root.join(&handle.run_id)
    } else {
        staging_root.clone()
    };
    let mut unrelated = std::process::Command::new("/bin/sleep")
        .arg("30")
        .current_dir(&unrelated_cwd)
        .spawn()
        .expect("spawn unrelated process with cwd in staging");
    let unrelated_pid = unrelated.id();

    let receipt = supervisor.revoke_grant("owner-1", &grant.grant_id).unwrap();
    assert_eq!(receipt.terminated_runs, 1);
    assert!(
        !process_exists(handle.pid),
        "harness process must be terminated by revocation"
    );

    // The unrelated process whose cwd is inside staging must NEVER be signalled!
    let still_running = unrelated.try_wait().unwrap().is_none();
    assert!(
        still_running && process_exists(unrelated_pid),
        "unrelated process PID {unrelated_pid} with cwd under staging must NEVER be signalled!"
    );

    let _ = unrelated.kill();
    let _ = unrelated.wait();
}

#[test]
fn harness_launched_on_short_lived_thread_survives_thread_exit_and_is_waited_and_revoked() {
    let tmp = TempDir::new("short-lived-launcher-thread");
    let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
    let workspace = tmp.path().join("workspace");
    let staging_root = tmp.path().join("staging");
    fs::create_dir_all(&workspace).unwrap();

    let grant = grants
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            label: "Thread Lifetime".to_string(),
            root_path: workspace.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    let supervisor = HarnessSupervisor::new(grants, staging_root).unwrap();

    // Part 1: Launch on a short-lived thread that exits immediately; main thread waits for output.
    let sup1 = supervisor.clone();
    let gid1 = grant.grant_id.clone();
    let handle1 = std::thread::spawn(move || {
        sup1.launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            scope: HarnessScope::ApprovedFolders,
            grant_id: Some(gid1),
            requires_write: false,
            app_data_dir: None,
            program: sh_path(),
            args: vec![
                "-c".to_string(),
                "sleep 0.2 && printf 'survived-launcher-thread-exit'".to_string(),
            ],
            env: vec![],
        })
        .unwrap()
    })
    .join()
    .unwrap();
    // Launching OS thread has completely exited! Wait briefly so any buggy PR_SET_PDEATHSIG
    // would fire immediately.
    std::thread::sleep(Duration::from_millis(80));
    let out1 = supervisor.wait_run(&handle1.run_id).unwrap();
    assert_eq!(out1.exit_code, Some(0));
    assert_eq!(out1.stdout, b"survived-launcher-thread-exit");

    // Part 2: Launch a long-lived harness on a short-lived thread that exits immediately,
    // verify it stays alive after launcher thread exit, and verify revoke_grant kills it cleanly.
    let sup2 = supervisor.clone();
    let gid2 = grant.grant_id.clone();
    let handle2 = std::thread::spawn(move || {
        sup2.launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            scope: HarnessScope::ApprovedFolders,
            grant_id: Some(gid2),
            requires_write: false,
            app_data_dir: None,
            program: sh_path(),
            args: vec!["-c".to_string(), "exec sleep 30".to_string()],
            env: vec![],
        })
        .unwrap()
    })
    .join()
    .unwrap();

    std::thread::sleep(Duration::from_millis(120));
    assert!(
        process_exists(handle2.pid),
        "harness PID {} must survive after its spawning OS thread exits",
        handle2.pid
    );

    let receipt = supervisor.revoke_grant("owner-1", &grant.grant_id).unwrap();
    assert_eq!(receipt.terminated_runs, 1);
    assert!(!process_exists(handle2.pid));
}

#[test]
fn overlapping_concurrent_launches_do_not_deadlock_on_inherited_pipes() {
    let tmp = TempDir::new("overlapping-launches");
    let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
    let workspace = tmp.path().join("workspace");
    let staging_root = tmp.path().join("staging");
    fs::create_dir_all(&workspace).unwrap();

    let grant = grants
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            label: "Overlap".to_string(),
            root_path: workspace,
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    let supervisor = HarnessSupervisor::new(grants, staging_root).unwrap();

    // Launch A pauses at `pre_exec_hook` while its `exec_err_w` pipe is open in the parent.
    let a_parked = Arc::new((Mutex::new(false), Condvar::new()));
    let a_release = Arc::new((Mutex::new(false), Condvar::new()));
    let a_parked_t = Arc::clone(&a_parked);
    let a_release_t = Arc::clone(&a_release);
    let sup_a = supervisor.clone();
    let gid_a = grant.grant_id.clone();

    let launcher_a = std::thread::spawn(move || {
        sup_a.launch_with_pre_exec_hook(
            HarnessRunRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-code".to_string(),
                scope: HarnessScope::ApprovedFolders,
                grant_id: Some(gid_a),
                requires_write: false,
                app_data_dir: None,
                program: sh_path(),
                args: vec!["-c".to_string(), "printf 'launch-a-ok'".to_string()],
                env: vec![],
            },
            move || {
                {
                    let (lock, cv) = &*a_parked_t;
                    *lock.lock().unwrap() = true;
                    cv.notify_all();
                }
                let (lock, cv) = &*a_release_t;
                let mut go = lock.lock().unwrap();
                while !*go {
                    go = cv.wait(go).unwrap();
                }
            },
        )
    });

    // Wait until Launch A is parked with its `exec_err` pipe open.
    {
        let (lock, cv) = &*a_parked;
        let mut parked = lock.lock().unwrap();
        while !*parked {
            parked = cv.wait(parked).unwrap();
        }
    }

    // Also open a real parent-owned O_CLOEXEC pipe writer BEFORE spawning Launch B so it is
    // open in the parent process across Launch B's `fork()` window (matching an overlapping
    // launch's `exec_err_w` before the parent closes its copy at `process.rs:1099`). On Linux,
    // Launch B's subreaper does not call `execve()`, so it MUST scrub this inherited writer;
    // dropping `inherited_probe_w` in the parent while Launch B is still running must yield
    // immediate EOF on `inherited_probe_r`.
    let mut probe_fds = [0 as libc::c_int; 2];
    assert_eq!(unsafe { libc::pipe(probe_fds.as_mut_ptr()) }, 0);
    unsafe {
        libc::fcntl(probe_fds[0], libc::F_SETFD, libc::FD_CLOEXEC);
        libc::fcntl(probe_fds[1], libc::F_SETFD, libc::FD_CLOEXEC);
    }

    // Spawn long-lived Launch B while Launch A is parked and `probe_fds[1]` is open in parent.
    let handle_b = supervisor
        .launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            scope: HarnessScope::ApprovedFolders,
            grant_id: Some(grant.grant_id),
            requires_write: false,
            app_data_dir: None,
            program: sh_path(),
            args: vec!["-c".to_string(), "exec sleep 30".to_string()],
            env: vec![],
        })
        .unwrap();

    // Close the parent's copy of the probe pipe writer while Launch B is still running.
    unsafe {
        libc::close(probe_fds[1]);
    }
    let mut pfd = libc::pollfd {
        fd: probe_fds[0],
        events: libc::POLLIN,
        revents: 0,
    };
    let poll_rc = unsafe { libc::poll(&mut pfd, 1, 1500) };
    let mut probe_byte = [0u8; 1];
    let probe_read = if poll_rc > 0 {
        unsafe { libc::read(probe_fds[0], probe_byte.as_mut_ptr().cast(), 1) }
    } else {
        -1
    };
    unsafe {
        libc::close(probe_fds[0]);
    }
    assert!(
        poll_rc > 0 && probe_read == 0,
        "parent-held O_CLOEXEC pipe writer inherited across Launch B's fork() was not scrubbed (poll_rc={poll_rc}, probe_read={probe_read})"
    );

    // Release Launch A while Launch B is still running!
    let started = Instant::now();
    {
        let (lock, cv) = &*a_release;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
    let handle_a = launcher_a.join().unwrap().unwrap();
    let out_a = supervisor.wait_run(&handle_a.run_id).unwrap();
    let elapsed = started.elapsed();

    assert_eq!(out_a.exit_code, Some(0));
    assert_eq!(out_a.stdout, b"launch-a-ok");
    assert!(
        elapsed < Duration::from_secs(5),
        "Launch A blocked on overlapping Launch B ({elapsed:?})"
    );
    assert!(
        process_exists(handle_b.pid),
        "Launch B should still be running independently"
    );

    let _ = supervisor.cancel_run(&handle_b.run_id).unwrap();
    assert!(!process_exists(handle_b.pid));
}

#[test]
fn continuous_stdout_writer_descendant_does_not_stall_teardown() {
    let tmp = TempDir::new("continuous-stdout");
    let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
    let app_data = tmp.path().join("app-data");
    let staging_root = tmp.path().join("staging");
    fs::create_dir_all(&app_data).unwrap();

    let supervisor = HarnessSupervisor::new(grants, staging_root).unwrap();
    let handle = supervisor
        .launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            scope: HarnessScope::AppData,
            grant_id: None,
            requires_write: false,
            app_data_dir: Some(app_data),
            program: sh_path(),
            args: vec![
                "-c".to_string(),
                // Background descendant blasts stdout continuously while direct child exits quickly.
                "(while true; do printf '0123456789abcdef0123456789abcdef\n'; done) & sleep 0.05"
                    .to_string(),
            ],
            env: vec![],
        })
        .unwrap();

    let started = Instant::now();
    let out = supervisor.wait_run(&handle.run_id).unwrap();
    let elapsed = started.elapsed();

    assert_eq!(out.exit_code, Some(0));
    assert!(
        !out.stdout.is_empty(),
        "expected bounded capture from continuous stdout writer"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "wait_run stalled against continuous stdout writer ({elapsed:?})"
    );
    assert!(
        live_descendant_pids_in_group(handle.pid).is_empty(),
        "continuous stdout writer descendant must be terminated before wait_run returns"
    );
}

#[test]
fn detached_descendant_closing_all_fds_and_scrubbing_env_is_terminated_on_wait_and_revoke() {
    let perl = PathBuf::from("/usr/bin/perl");
    if !perl.exists() {
        return;
    }

    let tmp = TempDir::new("stripped-detached-descendant");
    let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
    let workspace = tmp.path().join("workspace");
    let staging_root = tmp.path().join("staging");
    fs::create_dir_all(&workspace).unwrap();

    let grant = grants
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            label: "Stripped Detached".to_string(),
            root_path: workspace.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    let supervisor = HarnessSupervisor::new(grants, staging_root).unwrap();

    // Part 1: Direct harness spawns a double-forked `setsid()` grandchild that closes EVERY
    // FD (0..64, dropping stdout, stderr, and any domain pipe), `chdir("/")`, wipes `%ENV = ()`
    // (scrubbing `CHARIOX_HARNESS_DOMAIN`), and execs `/bin/sleep 30`, then exits immediately.
    // `wait_run` MUST still identify and terminate that stripped detached descendant via the
    // kernel-enforced domain boundary (macOS Seatbelt `sandbox_check` / Linux subreaper) BEFORE
    // returning or syncing staging!
    let wait_script = r#"
use POSIX qw(setsid _exit);
my $p1 = fork();
if ($p1 == 0) {
    setsid();
    my $p2 = fork();
    if ($p2 > 0) {
        open(my $fh, ">", "detached-wait.pid") or _exit(2);
        print $fh "$p2\n";
        close($fh);
        _exit(0);
    }
    chdir("/");
    for my $fd (0..64) { POSIX::close($fd); }
    %ENV = ();
    exec("/bin/sleep", "30");
    _exit(127);
}
waitpid($p1, 0);
for (1..100) {
    last if -s "detached-wait.pid";
    select(undef, undef, undef, 0.01);
}
"#;
    let handle1 = supervisor
        .launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            scope: HarnessScope::ApprovedFolders,
            grant_id: Some(grant.grant_id.clone()),
            requires_write: true,
            app_data_dir: None,
            program: perl.clone(),
            args: vec!["-e".to_string(), wait_script.to_string()],
            env: vec![],
        })
        .unwrap();
    let out1 = supervisor.wait_run(&handle1.run_id).unwrap();
    assert_eq!(out1.exit_code, Some(0));
    let detached_wait_pid: u32 = fs::read_to_string(workspace.join("detached-wait.pid"))
        .expect("detached-wait.pid written before exit")
        .trim()
        .parse()
        .expect("valid pid");
    assert!(
        !process_exists(detached_wait_pid),
        "fully stripped detached descendant PID {detached_wait_pid} (closed FDs + cleared env + setsid + chdir(/)) must NOT outlive wait_run!"
    );

    // Part 2: Direct harness spawns the same fully stripped detached descendant and stays alive;
    // `revoke_grant` MUST terminate BOTH the harness and the stripped detached descendant!
    let revoke_script = r#"
use POSIX qw(setsid _exit);
my $p1 = fork();
if ($p1 == 0) {
    setsid();
    my $p2 = fork();
    if ($p2 > 0) {
        POSIX::write(1, "$p2\n", length("$p2\n"));
        _exit(0);
    }
    chdir("/");
    for my $fd (0..64) { POSIX::close($fd); }
    %ENV = ();
    exec("/bin/sleep", "30");
    _exit(127);
}
waitpid($p1, 0);
sleep 30;
"#;
    // Write PID to a file inside the harness's workspace so we can read it before revocation
    // even while the harness stays alive (works on both Linux and macOS staging).
    let revoke_script_file = revoke_script.replace(
        r#"POSIX::write(1, "$p2\n", length("$p2\n"));"#,
        r#"open(my $fh, ">", "detached-revoke.pid"); print $fh "$p2\n"; close($fh);"#,
    );
    let handle2 = supervisor
        .launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            scope: HarnessScope::ApprovedFolders,
            grant_id: Some(grant.grant_id.clone()),
            requires_write: true,
            app_data_dir: None,
            program: perl,
            args: vec!["-e".to_string(), revoke_script_file],
            env: vec![],
        })
        .unwrap();

    let pid_file_path = if tmp.path().join("staging").join(&handle2.run_id).is_dir() {
        tmp.path()
            .join("staging")
            .join(&handle2.run_id)
            .join("detached-revoke.pid")
    } else {
        workspace.join("detached-revoke.pid")
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    let detached_revoke_pid: u32 = loop {
        if let Ok(text) = fs::read_to_string(&pid_file_path) {
            if let Ok(pid) = text.trim().parse::<u32>() {
                break pid;
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for detached-revoke.pid at {}",
            pid_file_path.display()
        );
        std::thread::sleep(Duration::from_millis(15));
    };
    std::thread::sleep(Duration::from_millis(80));
    assert!(
        process_exists(detached_revoke_pid),
        "stripped detached descendant PID {detached_revoke_pid} must be alive before revoke_grant"
    );

    let receipt = supervisor.revoke_grant("owner-1", &grant.grant_id).unwrap();
    assert_eq!(receipt.terminated_runs, 1);
    assert!(!process_exists(handle2.pid));
    assert!(
        !process_exists(detached_revoke_pid),
        "fully stripped detached descendant PID {detached_revoke_pid} survived revoke_grant!"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn sync_back_recovery_preserved_exposes_host_recovery_path_on_wait_and_cancel() {
    use std::io::{Seek, SeekFrom, Write};

    let tmp = TempDir::new("sync-back-recovery-path");
    let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
    let workspace = tmp.path().join("notes");
    let staging_root = tmp.path().join("staging");
    fs::create_dir_all(&workspace).unwrap();
    fs::write(workspace.join("note.txt"), b"v1-initial").unwrap();

    let grant = grants
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            label: "Recovery Path Propagation".to_string(),
            root_path: workspace.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    let supervisor = HarnessSupervisor::new(grants, staging_root.clone()).unwrap();
    let handle = supervisor
        .launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            scope: HarnessScope::ApprovedFolders,
            grant_id: Some(grant.grant_id),
            requires_write: true,
            app_data_dir: None,
            program: sh_path(),
            args: vec![
                "-c".to_string(),
                "printf 'harness-v2' > ./note.txt".to_string(),
            ],
            env: vec![],
        })
        .unwrap();

    let entered_publishing = Arc::new((Mutex::new(false), Condvar::new()));
    let release_publishing = Arc::new((Mutex::new(false), Condvar::new()));
    let entered_t = Arc::clone(&entered_publishing);
    let release_t = Arc::clone(&release_publishing);
    let sup_waiter = supervisor.clone();
    let run_id_waiter = handle.run_id.clone();

    // Open `note.txt` with O_RDWR inside the publish window so CAS swap detects an active
    // native editor writer on the displaced inode and returns `PublishedRecoveryPreserved`.
    let waiter = std::thread::spawn(move || {
        sup_waiter.wait_run_with_publish_hook(&run_id_waiter, move || {
            {
                let (lock, cv) = &*entered_t;
                *lock.lock().unwrap() = true;
                cv.notify_all();
            }
            let (lock, cv) = &*release_t;
            let mut go = lock.lock().unwrap();
            while !*go {
                go = cv.wait(go).unwrap();
            }
        })
    });

    {
        let (lock, cv) = &*entered_publishing;
        let mut entered = lock.lock().unwrap();
        while !*entered {
            entered = cv.wait(entered).unwrap();
        }
    }

    // Hold a native editor O_RDWR descriptor open on `note.txt` across sync-back!
    let mut editor_fd = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(workspace.join("note.txt"))
        .unwrap();

    // Start a concurrent `cancel_run` racing against `Publishing`.
    let sup_canceller = supervisor.clone();
    let run_id_canceller = handle.run_id.clone();
    let canceller = std::thread::spawn(move || sup_canceller.cancel_run(&run_id_canceller));
    std::thread::sleep(Duration::from_millis(60));

    // Release publication; broker preserves displaced inode under a visible recovery filename.
    {
        let (lock, cv) = &*release_publishing;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }

    let wait_err = waiter.join().unwrap().unwrap_err();
    let cancel_err = canceller.join().unwrap().unwrap_err();

    // Even AFTER sync-back returned, the native editor writes to its open FD — those bytes
    // must land intact at the reported `host_recovery_path`!
    editor_fd.set_len(0).unwrap();
    editor_fd.seek(SeekFrom::Start(0)).unwrap();
    editor_fd.write_all(b"editor-late-in-place-save").unwrap();
    editor_fd.sync_all().unwrap();
    drop(editor_fd);

    for (label, err) in [("wait_run", wait_err), ("cancel_run", cancel_err)] {
        assert_eq!(err.code(), "SYNC_BACK_CONFLICT", "{label} error code");
        assert!(
            err.is_post_publish_uncertain(),
            "{label} must classify recovery-preserved conflict as post-publish uncertain"
        );
        match err {
            HarnessError::SyncBackConflict {
                conflicted_paths,
                preserved_staging_dir,
                host_recovery_path,
                published,
            } => {
                assert_eq!(conflicted_paths, vec!["note.txt".to_string()], "{label}");
                assert!(published, "{label} must report published == true");
                assert!(
                    preserved_staging_dir.exists(),
                    "{label} must preserve staging dir"
                );
                let recovery = host_recovery_path
                    .unwrap_or_else(|| panic!("{label} dropped host_recovery_path!"));
                assert_eq!(
                    fs::read(workspace.join(&recovery)).unwrap(),
                    b"editor-late-in-place-save",
                    "{label}: reported host_recovery_path '{recovery}' must contain editor's saved bytes"
                );
            }
            other => panic!("{label}: expected SyncBackConflict, got {other:?}"),
        }
    }
    assert_eq!(fs::read(workspace.join("note.txt")).unwrap(), b"harness-v2");
}

#[cfg(target_os = "macos")]
#[test]
fn sync_back_partial_failure_after_first_publish_preserves_staging_for_wait_and_cancel() {
    use chariox_app_runtime::folder_grants::FolderQuotas;

    let tmp = TempDir::new("sync-back-partial-failure");
    let quotas = FolderQuotas {
        max_file_bytes: 64,
        ..FolderQuotas::default()
    };
    let grants =
        FolderGrantStore::open_with_quotas(&tmp.path().join("grants.sqlite"), quotas).unwrap();
    let workspace = tmp.path().join("notes");
    let staging_root = tmp.path().join("staging");
    fs::create_dir_all(&workspace).unwrap();

    let grant = grants
        .create_grant(CreateFolderGrant {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            label: "Partial Sync Failure".to_string(),
            root_path: workspace.clone(),
            access_mode: FolderAccessMode::ReadWrite,
        })
        .unwrap();

    let supervisor = HarnessSupervisor::new(grants, staging_root).unwrap();
    // Harness writes two files in lexicographical order:
    // - `a-ok.txt` (10 bytes <= 64): publishes cleanly to host.
    // - `b-too-big.txt` (128 bytes > 64): fails broker quota AFTER `a-ok.txt` published!
    let big_payload = "X".repeat(128);
    let handle = supervisor
        .launch(HarnessRunRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-code".to_string(),
            scope: HarnessScope::ApprovedFolders,
            grant_id: Some(grant.grant_id),
            requires_write: true,
            app_data_dir: None,
            program: sh_path(),
            args: vec![
                "-c".to_string(),
                format!(
                    "printf 'published!' > ./a-ok.txt && printf '{big_payload}' > ./b-too-big.txt"
                ),
            ],
            env: vec![],
        })
        .unwrap();

    let entered_publishing = Arc::new((Mutex::new(false), Condvar::new()));
    let release_publishing = Arc::new((Mutex::new(false), Condvar::new()));
    let entered_t = Arc::clone(&entered_publishing);
    let release_t = Arc::clone(&release_publishing);
    let sup_waiter = supervisor.clone();
    let run_id_waiter = handle.run_id.clone();

    let waiter = std::thread::spawn(move || {
        sup_waiter.wait_run_with_publish_hook(&run_id_waiter, move || {
            {
                let (lock, cv) = &*entered_t;
                *lock.lock().unwrap() = true;
                cv.notify_all();
            }
            let (lock, cv) = &*release_t;
            let mut go = lock.lock().unwrap();
            while !*go {
                go = cv.wait(go).unwrap();
            }
        })
    });

    {
        let (lock, cv) = &*entered_publishing;
        let mut entered = lock.lock().unwrap();
        while !*entered {
            entered = cv.wait(entered).unwrap();
        }
    }

    // Race `cancel_run` against `Publishing` so we prove BOTH `wait_run` AND `cancel_run`
    // receive `SyncBackPartialFailure` with `is_post_publish_uncertain() == true` and
    // intact preserved staging directory!
    let sup_canceller = supervisor.clone();
    let run_id_canceller = handle.run_id.clone();
    let canceller = std::thread::spawn(move || sup_canceller.cancel_run(&run_id_canceller));
    std::thread::sleep(Duration::from_millis(60));

    {
        let (lock, cv) = &*release_publishing;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }

    let wait_err = waiter.join().unwrap().unwrap_err();
    let cancel_err = canceller.join().unwrap().unwrap_err();

    assert_eq!(
        fs::read(workspace.join("a-ok.txt")).unwrap(),
        b"published!",
        "first file must have published before second file failed quota"
    );
    assert!(
        !workspace.join("b-too-big.txt").exists(),
        "oversized second file must not have published to host"
    );

    for (label, err) in [("wait_run", wait_err), ("cancel_run", cancel_err)] {
        assert_eq!(
            err.code(),
            "SYNC_BACK_PARTIAL_FAILURE",
            "{label}: expected SYNC_BACK_PARTIAL_FAILURE, got {err:?}"
        );
        assert!(
            err.is_post_publish_uncertain(),
            "{label}: partial post-publish failure must be classified post-publish uncertain"
        );
        match err {
            HarnessError::SyncBackPartialFailure {
                failed_path,
                preserved_staging_dir,
                ..
            } => {
                assert_eq!(failed_path, "b-too-big.txt", "{label}");
                assert!(
                    preserved_staging_dir.exists(),
                    "{label}: staging dir must be preserved after partial sync failure"
                );
                assert_eq!(
                    fs::read_to_string(preserved_staging_dir.join("b-too-big.txt")).unwrap(),
                    big_payload,
                    "{label}: unpublished file must remain intact inside preserved staging dir"
                );
            }
            other => panic!("{label}: expected SyncBackPartialFailure, got {other:?}"),
        }
    }
}
