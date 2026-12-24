//! A holder the owner listed under `kernel_access.standing_holders` is admitted for
//! `until-exit` access without a popup; every other request waits for the owner.
use super::*;
use std::process::Command;

/// A holder shell and a requester under it, both re-parented to init, so the requester sits
/// in the holder's tree but not in the kernel's (the test process).
struct OrphanHolder {
    dir: std::path::PathBuf,
    holder: u32,
    requester: u32,
}

impl OrphanHolder {
    fn start(root: &crate::test_support::TestWorktree, name: &str) -> Self {
        let dir = root.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let status = Command::new("sh")
            .args([
                "-c",
                r#"( sh -c 'echo $$ >"$0/holder"; sleep 600 & echo $! >"$0/requester"; wait' "$0" & )"#,
            ])
            .arg(&dir)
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
        Self {
            holder: read("holder"),
            requester: read("requester"),
            dir,
        }
    }

    fn executable(&self) -> String {
        process::inspect(self.holder).unwrap().0.executable
    }

    /// The request is answered without the owner, or the test fails instead of waiting.
    async fn admitted(
        &self,
        state: &KernelRuntimeState,
        term: KernelAccessTerm,
    ) -> KernelAccessGrant {
        tokio::time::timeout(Duration::from_secs(5), self.request(state, term))
            .await
            .expect("the request is waiting for an owner popup")
            .unwrap()
    }

    async fn request(
        &self,
        state: &KernelRuntimeState,
        term: KernelAccessTerm,
    ) -> Result<KernelAccessGrant, DaemonError> {
        state
            .request_kernel_access(
                process::inspect(self.requester).unwrap().0,
                RequestKernelAccessRequest {
                    reason: None,
                    holder_pid: Some(self.holder),
                    no_wait: false,
                    term: Some(term),

                    durable: false,
                    reattach_only: false,
                },
            )
            .await
    }
}

impl Drop for OrphanHolder {
    fn drop(&mut self) {
        for pid in [self.requester, self.holder] {
            if pid > 1 {
                unsafe { libc::kill(pid as i32, libc::SIGKILL) };
            }
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn list_standing(root: &crate::test_support::TestWorktree, harness: &str, executable: &str) {
    std::fs::write(
        root.path().join("config.toml"),
        format!(
            "[[kernel_access.standing_holders]]\nharness = \"{harness}\"\nexecutable = \"{executable}\"\n"
        ),
    )
    .unwrap();
}

fn grant_events(state: &KernelRuntimeState) -> Vec<(String, Option<String>)> {
    state
        .owned
        .durable_state_store
        .load_events_by_kind("kernel_access.grant")
        .unwrap()
        .into_iter()
        .map(|event| {
            (
                event.payload["outcome"].as_str().unwrap().to_owned(),
                event.payload["reason"].as_str().map(str::to_owned),
            )
        })
        .collect()
}

// A listed holder is admitted at once and audited as a standing grant; revoking it ends it
// like any grant, and the next request of the same holder is admitted again.
#[tokio::test]
async fn a_listed_holder_is_admitted_without_a_popup_and_revoking_does_not_stop_the_next() {
    crate::test_support::isolated_env_test!();
    let root = crate::test_support::TestWorktree::new("access-standing");
    let holder = OrphanHolder::start(&root, "holder");
    std::env::set_var("CHARIOX_CLAUDE_BIN", holder.executable());
    list_standing(&root, "claude", &holder.executable());
    let router = reopen_kernel(&root);
    let state = router.runtime_state();
    let grant = holder
        .admitted(&state, KernelAccessTerm::UntilHolderExits)
        .await;
    assert_eq!(grant.holder_pid, holder.holder);
    assert_eq!(grant.expires_at_ms, None);
    assert_eq!(state.list_kernel_access(&grant.owner_user_id).len(), 1);
    assert_eq!(
        grant_events(&state),
        [
            ("granted".to_owned(), Some("standing_policy".to_owned())),
            ("covered".to_owned(), Some("adopted".to_owned())),
        ]
    );
    assert_eq!(
        state
            .revoke_kernel_access(
                Some(&grant.owner_user_id),
                Some(&grant.grant_id),
                "revoked_by_owner"
            )
            .unwrap(),
        1
    );
    assert!(state.list_kernel_access(&grant.owner_user_id).is_empty());
    let again = holder
        .admitted(&state, KernelAccessTerm::UntilHolderExits)
        .await;
    assert_ne!(again.grant_id, grant.grant_id);
}

// The grant is an ordinary until-exit grant: a kernel restart brings it back while the holder
// lives.
#[tokio::test]
async fn a_standing_grant_survives_a_restart_while_its_holder_lives() {
    crate::test_support::isolated_env_test!();
    let root = crate::test_support::TestWorktree::new("access-standing-restart");
    let holder = OrphanHolder::start(&root, "holder");
    std::env::set_var("CHARIOX_CLAUDE_BIN", holder.executable());
    list_standing(&root, "claude", &holder.executable());
    let id = {
        let router = reopen_kernel(&root);
        let state = router.runtime_state();
        let grant = holder
            .admitted(&state, KernelAccessTerm::UntilHolderExits)
            .await;
        state.end_kernel_access_for_shutdown().unwrap();
        grant.grant_id
    };
    let router = reopen_kernel(&root);
    let state = router.runtime_state();
    assert_eq!(state.restore_kernel_access_grants().unwrap(), 1);
    assert!(state
        .owned
        .kernel_access
        .lock()
        .unwrap()
        .grants
        .contains_key(&id));
}

// Only an until-exit request of a listed harness and executable skips the popup.
#[tokio::test]
async fn a_request_that_does_not_match_the_list_waits_for_the_owner() {
    crate::test_support::isolated_env_test!();
    let root = crate::test_support::TestWorktree::new("access-standing-miss");
    let holder = OrphanHolder::start(&root, "holder");
    std::env::set_var("CHARIOX_CLAUDE_BIN", holder.executable());
    let router = reopen_kernel(&root);
    let state = router.runtime_state();
    // Each case leaves its request pending on the owner's popup: the timeout is the proof.
    for (config, term) in [
        (None, KernelAccessTerm::UntilHolderExits),
        (
            Some(("claude", holder.executable())),
            KernelAccessTerm::Minutes(30),
        ),
        (
            Some(("claude", "/not/the/holder".to_owned())),
            KernelAccessTerm::UntilHolderExits,
        ),
        (
            Some(("codex", holder.executable())),
            KernelAccessTerm::UntilHolderExits,
        ),
    ] {
        if let Some((harness, executable)) = &config {
            list_standing(&root, harness, executable);
        }
        let waited =
            tokio::time::timeout(Duration::from_millis(600), holder.request(&state, term)).await;
        assert!(waited.is_err(), "{config:?} {term:?} was admitted");
        state
            .revoke_kernel_access(None, None, "revoked_by_owner")
            .unwrap();
    }
    std::fs::write(
        root.path().join("config.toml"),
        format!(
            "[[kernel_access.standing_holders]]\nharness = \"claude\"\n\n[[kernel_access.standing_holders]]\nharness = \"claude\"\nexecutable = \"{}\"\n",
            holder.executable()
        ),
    )
    .unwrap();
    let grant = holder
        .admitted(&state, KernelAccessTerm::UntilHolderExits)
        .await;
    assert_eq!(
        grant.holder_pid, holder.holder,
        "a malformed entry hid the valid one"
    );
}

// EXT-24: status answers for one holder identity in the caller's own chain, never with the
// caller's grant for an unrelated or missing pid.
#[tokio::test]
async fn status_reports_the_named_holder_and_refuses_pids_outside_the_callers_chain() {
    crate::test_support::isolated_env_test!();
    let root = crate::test_support::TestWorktree::new("access-status-identity");
    let holder = OrphanHolder::start(&root, "holder");
    let unrelated = OrphanHolder::start(&root, "unrelated");
    std::env::set_var("CHARIOX_CLAUDE_BIN", holder.executable());
    list_standing(&root, "claude", &holder.executable());
    let router = reopen_kernel(&root);
    let state = router.runtime_state();
    let grant = holder
        .admitted(&state, KernelAccessTerm::UntilHolderExits)
        .await;
    let requester = process::inspect(holder.requester).unwrap().0;
    let status = state
        .kernel_access_status(&requester, Some(holder.holder))
        .unwrap();
    assert_eq!(status.state, KernelAccessHolderState::Granted);
    assert_eq!(
        status.follows,
        Some(0),
        "a grant that never subscribed follows nothing"
    );
    assert_eq!(status.grant.unwrap().grant_id, grant.grant_id);
    for pid in [unrelated.holder, unrelated.requester, 99_999_999] {
        let refused = state
            .kernel_access_status(&requester, Some(pid))
            .unwrap_err();
        assert_eq!(Refusal::exact(&refused), Some(Refusal::HolderOutside));
    }
    let outsider = process::inspect(unrelated.requester).unwrap().0;
    assert!(state
        .kernel_access_status(&outsider, Some(holder.holder))
        .is_err());
    assert_eq!(
        state
            .kernel_access_status(&outsider, Some(unrelated.holder))
            .unwrap()
            .state,
        KernelAccessHolderState::NotRequested
    );
}

// A program with no running parent below init or the user manager has no ancestor for the
// kernel to pick as holder. The refusal must say what to do next, in words that survive the
// external boundary.
#[tokio::test]
async fn a_requester_without_a_parent_is_told_how_to_name_its_holder() {
    crate::test_support::isolated_env_test!();
    let root = crate::test_support::TestWorktree::new("access-holder-unavailable");
    let orphan = OrphanHolder::start(&root, "orphan");
    let router = reopen_kernel(&root);
    let state = router.runtime_state();
    // orphan.requester now has orphan.holder as holder via default_holder's parent fallback.
    let requester = process::inspect(orphan.holder).unwrap().0;
    let refused = state
        .request_kernel_access(
            requester,
            RequestKernelAccessRequest {
                reason: None,
                holder_pid: None,
                no_wait: true,
                term: Some(KernelAccessTerm::UntilHolderExits),

                durable: false,
                reattach_only: false,
            },
        )
        .await
        .unwrap_err();
    assert!(
        refused.to_string().contains("--holder-pid"),
        "the refusal names the way out, got: {refused}"
    );
    assert_eq!(Refusal::exact(&refused), Some(Refusal::HolderUnavailable));
}

// Row 1048 (o#2107 follow-up): a systemd --user unit runs a service or script below the
// user's non-dumpable manager, and that process spawns `chariox` without `--holder-pid`.
// Request and status default to the running unit process and admit subsequent calls.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_requester_below_a_hidden_user_manager_defaults_to_its_running_parent() {
    crate::test_support::isolated_env_test!();
    let root = crate::test_support::TestWorktree::new("access-systemd-user-default-holder");
    let vault = root.path().join("vault.json");
    const PASSKEY: &str = "Access TEST Passkey";
    crate::secret::create_chariox_encrypted_vault_for_test(&vault, PASSKEY).unwrap();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.credential_vault = crate::config::UserCredentialVaultConfig {
        backend: crate::config::CredentialVaultBackend::CharioxEncrypted,
        path: vault.display().to_string(),
        ..Default::default()
    };
    let app = crate::test_support::bootstrap_authenticated_app(config).unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        std::sync::Arc::new(tokio::sync::Mutex::new(app)),
        32,
    );
    let state = router.runtime_state();

    let tree = process::NonDumpableTree::start("access-systemd-holder");
    let requester = process::inspect(tree.child).unwrap().0;
    let unit_main = process::inspect(tree.shell).unwrap().0;
    {
        let _hidden = tree.ensure_unreadable_exe();
        let _root = process::fault::inject(tree.priv_parent, libc::EPERM);
        assert_eq!(
            process::ancestry(&requester).unwrap(),
            [requester.clone(), unit_main.clone()]
        );

        let request = state.request_kernel_access(
            requester.clone(),
            RequestKernelAccessRequest {
                reason: Some("systemd unit without holder-pid".into()),
                holder_pid: None,
                no_wait: false,
                term: Some(KernelAccessTerm::UntilHolderExits),
                durable: false,
                reattach_only: false,
            },
        );
        let answer = async {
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
            .expect("access popup should appear for default holder below hidden manager");
            let pending = state.kernel_access_status(&requester, None).unwrap();
            assert_eq!(pending.state, KernelAccessHolderState::Pending);
            assert_eq!(pending.holder_pid, unit_main.pid);
            state
                .answer_terminal_runtime_interaction(
                    &prompt.session_id,
                    &prompt.interaction_id,
                    "approve",
                    None,
                    Some("local"),
                    Some(&ApprovalPasskey::new(PASSKEY)),
                    None,
                    Some(KernelConnectionClass::Terminal),
                )
                .await
                .expect("the owner's approval should resolve");
        };
        let (grant, ()) = tokio::join!(request, answer);
        let grant = grant.expect("default holder below hidden manager should be admitted");
        assert_eq!(grant.holder_pid, unit_main.pid);

        let status = state.kernel_access_status(&requester, None).unwrap();
        assert_eq!(status.state, KernelAccessHolderState::Granted);
        assert_eq!(status.holder_pid, unit_main.pid);
        assert!(state
            .access_grants_for(&requester)
            .unwrap()
            .iter()
            .any(|g| g.summary.grant_id == grant.grant_id));

        // The unit main process itself has no running parent below the hidden manager.
        let refused = state
            .request_kernel_access(
                unit_main.clone(),
                RequestKernelAccessRequest {
                    reason: None,
                    holder_pid: None,
                    no_wait: true,
                    term: Some(KernelAccessTerm::UntilHolderExits),
                    durable: false,
                    reattach_only: false,
                },
            )
            .await
            .unwrap_err();
        assert_eq!(Refusal::exact(&refused), Some(Refusal::HolderUnavailable));
    }
}

#[tokio::test]
async fn an_uncovered_program_can_follow_the_refusal_and_request_its_own_access() {
    crate::test_support::isolated_env_test!();
    let root = crate::test_support::TestWorktree::new("access-uncovered-recovery");
    let approved = OrphanHolder::start(&root, "approved");
    let uncovered = OrphanHolder::start(&root, "uncovered");
    std::env::set_var("CHARIOX_CLAUDE_BIN", approved.executable());
    list_standing(&root, "claude", &approved.executable());
    let router = reopen_kernel(&root);
    let state = router.runtime_state();
    approved
        .admitted(&state, KernelAccessTerm::UntilHolderExits)
        .await;
    let requester = process::inspect(uncovered.requester).unwrap().0;
    assert!(state.access_grants_for(&requester).unwrap().is_empty());
    let rejected = state
        .cover_kernel_access_process(
            &process::inspect(approved.requester).unwrap().0,
            None,
            &CoverKernelAccessProcessRequest {
                pid: uncovered.requester,
                start: None,
            },
        )
        .unwrap_err();
    assert_eq!(Refusal::exact(&rejected), Some(Refusal::CoverOutside));
    let message = Refusal::NotCovered.message();
    assert!(message.contains("From this program, run `chariox access request --until-exit`"));
    assert!(message.contains("cover cannot recover access after ancestry is lost"));
    let grant = uncovered
        .admitted(&state, KernelAccessTerm::UntilHolderExits)
        .await;
    assert_eq!(grant.holder_pid, uncovered.holder);
    assert!(state
        .access_grants_for(&requester)
        .unwrap()
        .iter()
        .any(|g| g.summary.grant_id == grant.grant_id));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn ssh_session_non_dumpable_ancestor_does_not_fail_as_unconfirmed() {
    crate::test_support::isolated_env_test!();
    let root = crate::test_support::TestWorktree::new("access-ssh-nondumpable");
    let tree = process::NonDumpableTree::start("standing-ssh-nondumpable");
    let _exe_guard = tree.ensure_unreadable_exe();
    let shell = process::inspect(tree.shell).unwrap().0;
    let requester = process::inspect(tree.child).unwrap().0;
    std::env::set_var("CHARIOX_CLAUDE_BIN", &shell.executable);
    list_standing(&root, "claude", &shell.executable);
    let router = reopen_kernel(&root);
    let state = router.runtime_state();

    // With a root-owned process (`sshd-session [priv]`) above the non-dumpable session
    // ancestor (`sshd-session: user@pts/N`), access checks must resolve cleanly instead
    // of looping forever on `kernel_access_unconfirmed`.
    {
        let _root_parent = process::fault::inject(tree.priv_parent, libc::EPERM);
        assert!(state
            .access_grants_for(&requester)
            .expect("must not fail with kernel_access_unconfirmed")
            .is_empty());
        let status = state
            .kernel_access_status(&requester, Some(shell.pid))
            .expect("status must succeed under SSH session ancestor");
        assert_eq!(status.state, KernelAccessHolderState::NotRequested);
        let grant = state
            .request_kernel_access(
                requester.clone(),
                RequestKernelAccessRequest {
                    reason: None,
                    holder_pid: Some(shell.pid),
                    no_wait: false,
                    term: Some(KernelAccessTerm::UntilHolderExits),

                    durable: false,
                    reattach_only: false,
                },
            )
            .await
            .expect("standing grant must be admitted under SSH session ancestor");
        assert_eq!(grant.holder_pid, shell.pid);
        assert!(state
            .access_grants_for(&requester)
            .unwrap()
            .iter()
            .any(|g| g.summary.grant_id == grant.grant_id));
    }

    // Without the root boundary above `tree.session`, `tree.priv_parent` (under the
    // kernel) sits above it: a child must not escape kernel ancestry via `PR_SET_DUMPABLE(0)`.
    assert_eq!(
        state.access_grants_for(&requester).err(),
        Some(Refusal::Unconfirmed)
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn hidepid2_non_dumpable_kernel_child_fails_closed_as_unconfirmed() {
    crate::test_support::isolated_env_test!();
    let root = crate::test_support::TestWorktree::new("access-hidepid2-nondumpable");
    let tree = process::NonDumpableTree::start("standing-hidepid2-nondumpable");
    let shell = process::inspect(tree.shell).unwrap().0;
    let requester = process::inspect(tree.child).unwrap().0;
    std::env::set_var("CHARIOX_CLAUDE_BIN", &shell.executable);
    list_standing(&root, "claude", &shell.executable);
    let router = reopen_kernel(&root);
    let state = router.runtime_state();

    // Simulate `/proc` `hidepid=2` hiding the same-UID non-dumpable `tree.session`
    // (between the kernel/priv_parent and shell/requester) with ENOENT. Access checks
    // and standing-grant admission must fail closed as `Unconfirmed`.
    {
        let _hidden_session = process::fault::inject(tree.session, libc::ENOENT);
        assert_eq!(
            state.access_grants_for(&requester).err(),
            Some(Refusal::Unconfirmed)
        );
        let err = state
            .request_kernel_access(
                requester.clone(),
                RequestKernelAccessRequest {
                    reason: None,
                    holder_pid: Some(shell.pid),
                    no_wait: false,
                    term: Some(KernelAccessTerm::UntilHolderExits),

                    durable: false,
                    reattach_only: false,
                },
            )
            .await
            .expect_err("hidepid=2 hidden non-dumpable child must not admit a standing grant");
        assert!(
            err.to_string().contains("could not confirm"),
            "expected unconfirmed refusal, got: {err}"
        );
        let wire = crate::runtime_transport::unix_access::access_transport_error(&err);
        assert_eq!(wire.code, "kernel_access_unconfirmed");
        assert!(
            !wire.retryable,
            "uninspectable ancestor gateway refusal must not loop on retries: {wire:?}"
        );
        assert!(
            wire.message.contains("host ancestry")
                && !wire.message.to_ascii_lowercase().contains("retry"),
            "gateway refusal must name ancestry cause and next step instead of generic retry: {}",
            wire.message
        );
    }

    // Also fail closed as `Unconfirmed` when an ancestor above `tree.session` disappears
    // with ENOENT under `hidepid=2`.
    {
        let _exe_guard = tree.ensure_unreadable_exe();
        let _hidden_parent = process::fault::inject(tree.priv_parent, libc::ENOENT);
        assert_eq!(
            state.access_grants_for(&requester).err(),
            Some(Refusal::Unconfirmed)
        );
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn row_1542_transient_process_check_failure_reports_unconfirmed_not_non_ancestor() {
    crate::test_support::isolated_env_test!();
    let root = crate::test_support::TestWorktree::new("access-row-1542-transient");
    let holder = OrphanHolder::start(&root, "holder");
    let unrelated = OrphanHolder::start(&root, "unrelated");
    let router = reopen_kernel(&root);
    let state = router.runtime_state();
    let requester = process::inspect(holder.requester).unwrap().0;

    // A genuinely unrelated PID still reports HolderOutside.
    let unrelated_err = state
        .request_kernel_access(
            requester.clone(),
            RequestKernelAccessRequest {
                reason: None,
                holder_pid: Some(unrelated.holder),
                no_wait: true,
                term: Some(KernelAccessTerm::UntilHolderExits),
                durable: false,
                reattach_only: false,
            },
        )
        .await
        .expect_err("unrelated holder pid must be denied");
    assert_eq!(Refusal::exact(&unrelated_err), Some(Refusal::HolderOutside));

    // A transient OS check failure during the holder lookup (after the initial ancestry check
    // succeeds) must still deny the request, reporting Unconfirmed ("could not confirm" / "Try
    // again") rather than falsely claiming the holder is not an ancestor.
    let _transient = process::fault::inject_after(requester.pid, 2, libc::EIO);
    let transient_err = state
        .request_kernel_access(
            requester,
            RequestKernelAccessRequest {
                reason: None,
                holder_pid: Some(holder.holder),
                no_wait: true,
                term: Some(KernelAccessTerm::UntilHolderExits),
                durable: false,
                reattach_only: false,
            },
        )
        .await
        .expect_err("transient process check failure must still deny access");
    assert_eq!(Refusal::exact(&transient_err), Some(Refusal::Unconfirmed));
    let message = transient_err.to_string();
    assert!(
        message.contains("could not confirm") && message.contains("Try again"),
        "expected unconfirmed retry guidance, got: {message}"
    );
}
