#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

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
    } = err
    else {
        panic!("expected SyncBackConflict, got {err:?}");
    };
    assert_eq!(conflicted_paths, vec!["doc.md".to_string()]);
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
