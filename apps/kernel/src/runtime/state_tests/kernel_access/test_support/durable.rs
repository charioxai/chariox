//! Row 1030 (C1030-2): owner-approved durable external agent identities survive restarts and
//! simulated host reboots, re-attach without a second popup, isolate unrelated executables,
//! and stop re-attaching on grant revocation, durable identity revocation, or passkey rotation.
use super::*;
use std::process::Command;

const PASSKEY: &str = "Durable Access TEST Passkey";

struct DurableHolder {
    dir: std::path::PathBuf,
    holder: u32,
    requester: u32,
}

impl DurableHolder {
    fn start(root: &crate::test_support::TestWorktree, name: &str, shell_bin: &str) -> Self {
        let dir = root.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let status = Command::new("sh")
            .args([
                "-c",
                r#"( "$1" -c 'echo $$ >"$0/holder"; sleep 600 & echo $! >"$0/requester"; wait' "$0" & )"#,
            ])
            .arg(&dir)
            .arg(shell_bin)
            .status()
            .unwrap();
        assert!(status.success());
        let read = |file: &str| {
            let started = Instant::now();
            loop {
                if let Some(pid) = std::fs::read_to_string(dir.join(file))
                    .ok()
                    .and_then(|text| text.trim().parse().ok())
                {
                    break pid;
                }
                assert!(started.elapsed() < Duration::from_secs(5), "{file} missing");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let started_holder = Self {
            holder: read("holder"),
            requester: read("requester"),
            dir,
        };
        // The requester is a copy of the shell until it becomes `sleep`, which changes its
        // identity: a test takes that identity only once it has settled.
        let shell = process::inspect(started_holder.holder)
            .unwrap()
            .0
            .executable;
        let started = Instant::now();
        while process::inspect(started_holder.requester)
            .map_or(true, |(requester, _)| requester.executable == shell)
        {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "the requester never started its own program"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        started_holder
    }

    fn kill_and_wait(&mut self) {
        for pid in [self.requester, self.holder] {
            if pid > 1 {
                unsafe { libc::kill(pid as i32, libc::SIGKILL) };
            }
        }
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(5) {
            let holder_gone = process::inspect(self.holder).is_err();
            let requester_gone = process::inspect(self.requester).is_err();
            if holder_gone && requester_gone {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.holder = 0;
        self.requester = 0;
    }

    fn requester_identity(&self) -> ProcessIdentity {
        process::inspect(self.requester).unwrap().0
    }
}

impl Drop for DurableHolder {
    fn drop(&mut self) {
        self.kill_and_wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn open_vault_kernel(
    root: &crate::test_support::TestWorktree,
) -> crate::runtime::router::CommandRouter {
    let vault = root.path().join("vault.json");
    if !vault.exists() {
        crate::secret::create_chariox_encrypted_vault_for_test(&vault, PASSKEY).unwrap();
    }
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.state.path = Some(root.path().join("state.db").display().to_string());
    config.user_config_path = root.path().join("config.toml");
    config.user_config.credential_vault = crate::config::UserCredentialVaultConfig {
        backend: crate::config::CredentialVaultBackend::CharioxEncrypted,
        path: vault.display().to_string(),
        ..Default::default()
    };
    let app = crate::test_support::bootstrap_authenticated_app(config).unwrap();
    crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        std::sync::Arc::new(tokio::sync::Mutex::new(app)),
        32,
    )
}

async fn approve_durable(
    state: &KernelRuntimeState,
    holder: &DurableHolder,
    reply: Option<&str>,
) -> KernelAccessGrant {
    let req = state.request_kernel_access(
        holder.requester_identity(),
        RequestKernelAccessRequest {
            reason: Some("Coordinator runner".into()),
            holder_pid: Some(holder.holder),
            no_wait: false,
            term: Some(KernelAccessTerm::UntilHolderExits),
            durable: true,
            reattach_only: false,
        },
    );
    let approve = async {
        let prompt = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(prompt) = state
                    .passkey_prompts_for("local")
                    .into_iter()
                    .find(|p| p.kind == PasskeyPromptKind::AccessGrant)
                {
                    break prompt;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("durable access popup should appear");
        assert!(
            prompt.message.contains("durable access")
                && prompt
                    .message
                    .contains("re-attach after restarts and reboots"),
            "unexpected durable popup copy: {}",
            prompt.message
        );
        state
            .answer_terminal_runtime_interaction(
                &prompt.session_id,
                &prompt.interaction_id,
                "approve",
                reply,
                Some("local"),
                Some(&ApprovalPasskey::new(PASSKEY)),
                None,
                Some(KernelConnectionClass::Terminal),
            )
            .await
            .expect("owner approval should resolve");
    };
    let (grant, ()) = tokio::join!(req, approve);
    grant.expect("durable grant should succeed")
}

#[tokio::test]
async fn durable_approval_persists_across_simulated_reboot_and_reattaches_without_popup() {
    crate::test_support::isolated_env_test!();
    let root = crate::test_support::TestWorktree::new("access-durable-reboot");
    let approved_bin = root.path().join("approved-runner-sh");
    let other_bin = root.path().join("other-runner-sh");
    std::fs::copy("/bin/sh", &approved_bin).unwrap();
    std::fs::copy("/bin/sh", &other_bin).unwrap();

    let (durable_id, first_pid) = {
        let router = open_vault_kernel(&root);
        let state = router.runtime_state();
        let mut first = DurableHolder::start(&root, "first", approved_bin.to_str().unwrap());

        // Before approval, reattach_only fails fast without raising a popup.
        let before = state
            .request_kernel_access(
                first.requester_identity(),
                RequestKernelAccessRequest {
                    reason: None,
                    holder_pid: Some(first.holder),
                    no_wait: false,
                    term: Some(KernelAccessTerm::UntilHolderExits),
                    durable: true,
                    reattach_only: true,
                },
            )
            .await
            .unwrap_err();
        assert_eq!(Refusal::exact(&before), Some(Refusal::NotCovered));
        assert!(state.passkey_prompts_for("local").is_empty());

        let grant = approve_durable(&state, &first, None).await;
        let durable_id = grant
            .durable_identity_id
            .clone()
            .expect("approved durable grant must record durable_identity_id");
        assert!(durable_id.starts_with(DURABLE_IDENTITY_PREFIX));
        assert_eq!(
            state.list_durable_kernel_access_identities("local").len(),
            1
        );
        assert_eq!(
            state
                .access_grants_for(&first.requester_identity())
                .unwrap()
                .len(),
            1
        );

        let first_pid = first.holder;
        // Simulate host reboot: holder exits and kernel stops.
        first.kill_and_wait();
        state.end_kernel_access_for_shutdown().unwrap();
        (durable_id, first_pid)
    };

    // Kernel restarts after reboot: 0 live grants (old holder gone), durable identity still stored.
    let router = open_vault_kernel(&root);
    let state = router.runtime_state();
    assert_eq!(state.restore_kernel_access_grants().unwrap(), 0);
    assert!(state.list_kernel_access("local").is_empty());
    let listed = state.list_durable_kernel_access_identities("local");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].identity_id, durable_id);

    // Brand-new holder process of the approved executable (different PID & start time).
    let second = DurableHolder::start(&root, "second", approved_bin.to_str().unwrap());
    assert_ne!(second.holder, first_pid);
    let status_before = state
        .kernel_access_status(&second.requester_identity(), Some(second.holder))
        .unwrap();
    assert_eq!(status_before.state, KernelAccessHolderState::NotRequested);
    assert_eq!(
        status_before.reason.as_ref().map(|r| r.code.as_str()),
        Some("kernel_access_durable_reattach_available")
    );

    // Re-attach succeeds immediately without any owner popup.
    let reattached = tokio::time::timeout(
        Duration::from_secs(5),
        state.request_kernel_access(
            second.requester_identity(),
            RequestKernelAccessRequest {
                reason: None,
                holder_pid: Some(second.holder),
                no_wait: false,
                term: Some(KernelAccessTerm::UntilHolderExits),
                durable: true,
                reattach_only: true,
            },
        ),
    )
    .await
    .expect("durable re-attach must not wait for an owner popup")
    .expect("durable re-attach should succeed");
    assert_eq!(reattached.holder_pid, second.holder);
    assert_eq!(
        reattached.durable_identity_id.as_deref(),
        Some(durable_id.as_str())
    );
    assert!(state.passkey_prompts_for("local").is_empty());
    assert_eq!(
        state
            .access_grants_for(&second.requester_identity())
            .unwrap()
            .len(),
        1
    );

    // An unrelated executable cannot re-attach and raises no popup.
    let unrelated = DurableHolder::start(&root, "other", other_bin.to_str().unwrap());
    let denied = state
        .request_kernel_access(
            unrelated.requester_identity(),
            RequestKernelAccessRequest {
                reason: None,
                holder_pid: Some(unrelated.holder),
                no_wait: false,
                term: Some(KernelAccessTerm::UntilHolderExits),
                durable: true,
                reattach_only: true,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(Refusal::exact(&denied), Some(Refusal::NotCovered));
    assert!(state.passkey_prompts_for("local").is_empty());
}

#[tokio::test]
async fn revoking_durable_grant_or_identity_or_passkey_rotation_stops_reattach() {
    crate::test_support::isolated_env_test!();
    let root = crate::test_support::TestWorktree::new("access-durable-revoke");
    let approved_bin = root.path().join("approved-runner-sh");
    std::fs::copy("/bin/sh", &approved_bin).unwrap();

    let router = open_vault_kernel(&root);
    let state = router.runtime_state();
    let mut holder = DurableHolder::start(&root, "h1", approved_bin.to_str().unwrap());

    // 1. Revoking the live grant also revokes its backing durable identity.
    let grant = approve_durable(&state, &holder, None).await;
    let revoked = state
        .revoke_kernel_access(Some("local"), Some(&grant.grant_id), "explicit_revoke")
        .unwrap();
    assert_eq!(
        revoked, 2,
        "revokes both the live grant and its durable identity"
    );
    assert!(state.list_kernel_access("local").is_empty());
    assert!(state
        .list_durable_kernel_access_identities("local")
        .is_empty());
    let denied = state
        .request_kernel_access(
            holder.requester_identity(),
            RequestKernelAccessRequest {
                reason: None,
                holder_pid: Some(holder.holder),
                no_wait: false,
                term: Some(KernelAccessTerm::UntilHolderExits),
                durable: true,
                reattach_only: true,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(Refusal::exact(&denied), Some(Refusal::NotCovered));

    // 2. Revoking by durable_identity_id when no live grant exists (post-reboot) stops re-attach.
    let grant2 = approve_durable(&state, &holder, None).await;
    let durable_id2 = grant2.durable_identity_id.clone().unwrap();
    holder.kill_and_wait();
    state.sweep_kernel_access();
    assert!(state.list_kernel_access("local").is_empty());
    assert_eq!(
        state.list_durable_kernel_access_identities("local").len(),
        1
    );
    assert_eq!(
        state
            .revoke_kernel_access(Some("local"), Some(&durable_id2), "explicit_revoke")
            .unwrap(),
        1
    );
    assert!(state
        .list_durable_kernel_access_identities("local")
        .is_empty());

    // 3. Another machine names the grant it knew: taken back too, although the agent has been
    // re-attached under a new one since.
    let known_elsewhere = approve_durable(
        &state,
        &DurableHolder::start(&root, "h3", approved_bin.to_str().unwrap()),
        None,
    )
    .await
    .grant_id;
    state.sweep_kernel_access();
    let back = DurableHolder::start(&root, "h4", approved_bin.to_str().unwrap());
    let reattached = state
        .request_kernel_access(
            back.requester_identity(),
            RequestKernelAccessRequest {
                reason: None,
                holder_pid: Some(back.holder),
                no_wait: false,
                term: Some(KernelAccessTerm::UntilHolderExits),
                durable: true,
                reattach_only: true,
            },
        )
        .await
        .unwrap();
    assert_ne!(reattached.grant_id, known_elsewhere);
    assert_eq!(
        state
            .revoke_kernel_access(Some("local"), Some(&known_elsewhere), "explicit_revoke")
            .unwrap(),
        2
    );
    assert!(state.list_kernel_access("local").is_empty());
    assert!(state
        .list_durable_kernel_access_identities("local")
        .is_empty());

    // 4. Passkey rotation revokes both live grants and durable identities.
    let holder2 = DurableHolder::start(&root, "h2", approved_bin.to_str().unwrap());
    let _grant3 = approve_durable(&state, &holder2, None).await;
    assert_eq!(
        state.list_durable_kernel_access_identities("local").len(),
        1
    );
    state
        .revoke_kernel_access(None, None, "passkey_rotation")
        .unwrap();
    assert!(state.list_kernel_access("local").is_empty());
    assert!(state
        .list_durable_kernel_access_identities("local")
        .is_empty());
    let after_rotation = state
        .request_kernel_access(
            holder2.requester_identity(),
            RequestKernelAccessRequest {
                reason: None,
                holder_pid: Some(holder2.holder),
                no_wait: false,
                term: Some(KernelAccessTerm::UntilHolderExits),
                durable: true,
                reattach_only: true,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(Refusal::exact(&after_rotation), Some(Refusal::NotCovered));
}

#[tokio::test]
async fn durable_request_refuses_minutes_and_timed_owner_override_downgrades_to_non_durable() {
    crate::test_support::isolated_env_test!();
    let root = crate::test_support::TestWorktree::new("access-durable-policy");
    let approved_bin = root.path().join("approved-runner-sh");
    std::fs::copy("/bin/sh", &approved_bin).unwrap();

    let router = open_vault_kernel(&root);
    let state = router.runtime_state();
    let holder = DurableHolder::start(&root, "h1", approved_bin.to_str().unwrap());

    let err = state
        .request_kernel_access(
            holder.requester_identity(),
            RequestKernelAccessRequest {
                reason: None,
                holder_pid: Some(holder.holder),
                no_wait: false,
                term: Some(KernelAccessTerm::Minutes(30)),
                durable: true,
                reattach_only: false,
            },
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("--minutes"),
        "expected minutes refusal, got: {err}"
    );

    // Owner overrides a durable request to 15 minutes -> non-durable timed grant, zero durable identities.
    let downgraded = approve_durable(&state, &holder, Some("15")).await;
    assert_eq!(downgraded.term, KernelAccessTerm::Minutes(15));
    assert_eq!(downgraded.durable_identity_id, None);
    assert!(state
        .list_durable_kernel_access_identities("local")
        .is_empty());
}
