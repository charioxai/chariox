use super::cover::{detached, kill_pid};
use super::*;
use crate::local::CoverKernelAccessJobRequest;
use std::path::PathBuf;

struct DetachedGuard(u32);

impl Drop for DetachedGuard {
    fn drop(&mut self) {
        if self.0 > 1 && process::inspect(self.0).is_ok() {
            kill_pid(self.0);
        }
    }
}

#[tokio::test]
async fn covered_scheduled_job_survives_restart_while_holder_lives_and_ends_when_holder_exits() {
    let root = crate::test_support::TestWorktree::new("job-cover-restart");
    let holder_guard = DetachedGuard(detached(root.path(), "holder", "exec sleep 600"));
    let detached_guard = DetachedGuard(detached(root.path(), "detached", "exec sleep 600"));
    let holder = process::inspect(holder_guard.0).unwrap().0;
    let detached_peer = process::inspect(detached_guard.0).unwrap().0;

    let (job_file, token) = {
        let router = reopen_kernel(&root);
        let state = router.runtime_state();
        let summary = KernelAccessGrant {
            covered: Vec::new(),
            covered_jobs: Vec::new(),
            durable_identity_id: None,
            grant_id: "kept-job-grant".into(),
            owner_user_id: "local".into(),
            holder_pid: holder.pid,
            holder_executable: holder.executable.clone(),
            holder_harness: None,
            term: KernelAccessTerm::UntilHolderExits,
            expires_at_ms: None,
        };
        {
            let mut access = state.owned.kernel_access.lock().unwrap();
            state
                .admit_grant(
                    &mut access,
                    "kept-job-grant".into(),
                    summary,
                    holder.clone(),
                    None,
                )
                .unwrap();
        }
        let (grant_id, covered) = state
            .cover_kernel_access_job(
                &holder,
                None,
                &CoverKernelAccessJobRequest {
                    name: "nightly-reap".into(),
                },
            )
            .unwrap();
        assert_eq!(grant_id, "kept-job-grant");
        let file = PathBuf::from(&covered.file);
        let token = std::fs::read_to_string(&file).unwrap().trim().to_owned();
        let found = state
            .access_grant_for_job_token(&detached_peer, &token)
            .unwrap()
            .expect("detached peer admitted by covered job");
        assert_eq!(found.0.summary.grant_id, "kept-job-grant");
        assert_eq!(found.1, "nightly-reap");
        // Audit event stores only sha256 + path, never the plaintext token.
        let events = state
            .owned
            .durable_state_store
            .load_events_by_kind("kernel_access.grant")
            .unwrap();
        for event in &events {
            let serialized = event.payload.to_string();
            assert!(
                !serialized.contains(&token),
                "audit event must never contain plaintext job token"
            );
        }
        state.end_kernel_access_for_shutdown().unwrap();
        assert!(file.is_file(), "until-exit job file survives restart");
        (file, token)
    };

    // Reopen kernel while holder is still alive: grant + covered job are restored.
    {
        let router = reopen_kernel(&root);
        let state = router.runtime_state();
        assert_eq!(state.restore_kernel_access_grants().unwrap(), 1);
        let found = state
            .access_grant_for_job_token(&detached_peer, &token)
            .unwrap()
            .expect("restored covered job still admits detached peer");
        assert_eq!(found.0.summary.grant_id, "kept-job-grant");
    }

    // Kill the holder: restart cleans up and unlinks the job file.
    kill_pid(holder_guard.0);
    {
        let router = reopen_kernel(&root);
        let state = router.runtime_state();
        assert_eq!(state.restore_kernel_access_grants().unwrap(), 0);
        assert!(
            !job_file.exists(),
            "job file must be unlinked once holder exited"
        );
        assert!(state
            .access_grant_for_job_token(&detached_peer, &token)
            .unwrap()
            .is_none());
    }
}

#[tokio::test]
async fn covered_scheduled_job_validates_names_and_enforces_limit() {
    let root = crate::test_support::TestWorktree::new("job-cover-limits");
    let holder_guard = DetachedGuard(detached(root.path(), "holder", "exec sleep 600"));
    let router = reopen_kernel(&root);
    let state = router.runtime_state();
    let holder = process::inspect(holder_guard.0).unwrap().0;
    let summary = KernelAccessGrant {
        covered: Vec::new(),
        covered_jobs: Vec::new(),
        durable_identity_id: None,
        grant_id: "limit-grant".into(),
        owner_user_id: "local".into(),
        holder_pid: holder.pid,
        holder_executable: holder.executable.clone(),
        holder_harness: None,
        term: KernelAccessTerm::UntilHolderExits,
        expires_at_ms: None,
    };
    {
        let mut access = state.owned.kernel_access.lock().unwrap();
        state
            .admit_grant(
                &mut access,
                "limit-grant".into(),
                summary,
                holder.clone(),
                None,
            )
            .unwrap();
    }
    for bad in ["", "   ", "bad\nname", &"a".repeat(129)] {
        let err = state
            .cover_kernel_access_job(
                &holder,
                None,
                &CoverKernelAccessJobRequest { name: bad.into() },
            )
            .unwrap_err();
        assert_eq!(Refusal::exact(&err), Some(Refusal::CoverJobName), "{bad:?}");
    }
    let mut files = Vec::new();
    for index in 0..crate::runtime::state::kernel_access::job_cover::MAX_COVERED_JOBS {
        let (_, covered) = state
            .cover_kernel_access_job(
                &holder,
                None,
                &CoverKernelAccessJobRequest {
                    name: format!("job-{index}"),
                },
            )
            .unwrap();
        files.push(PathBuf::from(covered.file));
    }
    let limit_err = state
        .cover_kernel_access_job(
            &holder,
            None,
            &CoverKernelAccessJobRequest {
                name: "one-too-many".into(),
            },
        )
        .unwrap_err();
    assert_eq!(Refusal::exact(&limit_err), Some(Refusal::CoverJobLimit));

    // A kernel-launched child process cannot use a covered job credential to escape.
    let mut child = std::process::Command::new("sleep")
        .arg("600")
        .spawn()
        .unwrap();
    let child_id = process::inspect(child.id()).unwrap().0;
    let token = std::fs::read_to_string(&files[0])
        .unwrap()
        .trim()
        .to_owned();
    assert!(
        state
            .access_grant_for_job_token(&child_id, &token)
            .unwrap()
            .is_none(),
        "kernel-launched child must not authenticate via job token"
    );
    child.kill().unwrap();
    child.wait().unwrap();

    // Revoking cleans up all 16 files.
    state
        .revoke_kernel_access(None, Some("limit-grant"), "owner_revoked")
        .unwrap();
    for file in files {
        assert!(!file.exists(), "file still present after revoke: {file:?}");
    }
}
