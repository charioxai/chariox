use super::*;

// EA2-11: the target's popup names the agent, not the file the origin happened to run
// ("2.1.296" for Claude Code, "node" for Codex).
#[test]
fn a_grant_holder_is_named_by_its_harness_before_its_executable() {
    use crate::local::{KernelAccessGrant, KernelAccessTerm};
    let grant = |executable: &str, harness: Option<&str>| KernelAccessGrant {
        covered: Vec::new(),
        covered_jobs: Vec::new(),
        grant_id: "g".into(),
        owner_user_id: "local".into(),
        holder_pid: 1,
        holder_executable: executable.into(),
        holder_harness: harness.map(str::to_owned),
        term: KernelAccessTerm::UntilHolderExits,
        expires_at_ms: None,

        durable_identity_id: None,
    };
    assert_eq!(
        harness_name(&grant(
            "/home/u/.local/share/claude/versions/2.1.296",
            Some("claude")
        )),
        "claude"
    );
    assert_eq!(
        harness_name(&grant("/usr/bin/node", Some("codex"))),
        "codex"
    );
    assert_eq!(harness_name(&grant("/usr/bin/aider", None)), "aider");
}

// A request whose grant ended is not sent: it never gets as far as resolving the kernel.
#[tokio::test]
async fn a_request_under_an_ended_grant_is_not_forwarded() {
    let app =
        crate::test_support::bootstrap_authenticated_app(crate::config::DaemonConfig::for_tests())
            .unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(Mutex::new(app)),
        32,
    );
    let origin = Origin {
        grant_id: "ended-grant".into(),
        harness: "claude".into(),
        background_work: None,
    };
    let request = LocalDaemonRequest::ListSessions(crate::local::ListSessionsRequest);
    let error = router
        .kernel_gateway()
        .forward("b3", &origin, "cmd-1", &request, Duration::from_secs(1))
        .await
        .unwrap_err();
    assert_eq!(error.code(), "kernel_access_ended");
    assert!(error.message().contains("nothing was sent"));
}

// C1030-1: revoking the local grant aborts an in-flight gateway wait immediately instead of
// waiting for the 30s-150s request deadline.
#[tokio::test]
async fn until_local_access_ended_aborts_immediately_when_grant_is_revoked() {
    let app =
        crate::test_support::bootstrap_authenticated_app(crate::config::DaemonConfig::for_tests())
            .unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(Mutex::new(app)),
        32,
    );
    let state = router.runtime_state();
    let holder = crate::runtime::kernel_access::process::inspect(std::process::id())
        .unwrap()
        .0;
    let grant_id = state.insert_access_grant_held_by_for_test(holder, "local");
    let origin = Origin {
        grant_id: grant_id.clone(),
        harness: "claude".into(),
        background_work: None,
    };
    let gateway = router.kernel_gateway();
    let started = std::time::Instant::now();
    let revoke = async {
        tokio::time::sleep(Duration::from_millis(40)).await;
        state
            .revoke_kernel_access(Some("local"), Some(&grant_id), "explicit_revoke")
            .unwrap();
    };
    let (error, ()) = tokio::join!(
        tokio::time::timeout(
            Duration::from_secs(2),
            gateway.until_local_access_ended("b3", &origin),
        ),
        revoke
    );
    let error = error.expect("local access revocation must abort the wait immediately");
    assert_eq!(error.code(), "kernel_access_ended");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "took {:?}",
        started.elapsed()
    );
}

// Revoking a gateway ends its event streams too, not only its requests.
#[tokio::test]
async fn a_revoked_gateway_key_gets_no_event_stream() {
    let config = crate::config::DaemonConfig::for_tests();
    let app = crate::test_support::bootstrap_authenticated_app(config.clone()).unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(Mutex::new(app)),
        32,
    );
    let key = "gateway-relay-public-key";
    let gateway = router.kernel_gateway();
    assert!(gateway
        .admit_origin(
            key,
            Some(origins::Named {
                kernel: "kernel-a",
                name: None,
                harness: "claude",
            })
        )
        .unwrap());
    router
        .admit_relay_stream(key, None)
        .expect("a live gateway streams");
    let client_id = format!(
        "{}{}",
        origins::CLIENT_PREFIX,
        crate::runtime::terminal_pairings::public_key_thumbprint(key)
    );
    let path = origins::path_in(&config.private_runtime_state_root());
    origins::revoke(&path, &client_id).unwrap().unwrap();
    router
        .admit_relay_stream(key, None)
        .expect_err("a revoked gateway gets no stream");
}

// EA2-09(c): with the relay stalled, a kernel without an open link is
// unreachable within the connect bound; an open link that stalls times out.
#[test]
fn a_stalled_connect_is_unreachable_and_a_stalled_request_times_out() {
    assert_eq!(
        map_open_failure("b3", LinkFailure::TimedOut).code(),
        "kernel_unreachable"
    );
    assert_eq!(
        map_failure("b3", LinkFailure::TimedOut).code(),
        "kernel_request_timeout"
    );
    assert_eq!(
        map_open_failure("b3", LinkFailure::Closed).code(),
        "kernel_connection_lost"
    );
    // A target that restarted with a new key cannot read an old pinned request: retry, not "update".
    let unreadable = chariox_relay::protocol::RelayError {
        code: "invalid_request".into(),
        message: "invalid relay request payload: aead::Error".into(),
        retryable: false,
    };
    assert_eq!(
        map_failure("b3", LinkFailure::Relay(unreadable)).code(),
        "kernel_unreachable"
    );
    // EA2-09(a): the target killed with a request in flight is a lost connection, not a raw relay code.
    let disconnected = chariox_relay::protocol::RelayError {
        code: "target_disconnected".into(),
        message: "the target disconnected".into(),
        retryable: true,
    };
    assert_eq!(
        map_failure("b3", LinkFailure::Relay(disconnected)).code(),
        "kernel_connection_lost"
    );
}

#[test]
fn removed_request_refusal_is_incompatible_while_decrypt_failure_stays_unreachable() {
    let protocol = crate::local::LOCAL_DAEMON_PROTOCOL_VERSION;
    for message in [
            format!(
                "invalid request: unknown request type `RunShellCommand`. This kernel (protocol {protocol}) does not support this request; update the Chariox client or kernel so both match."
            ),
            format!(
                "invalid relay request payload: unknown request type `RunShellCommand`. This kernel (protocol {protocol}) does not support this request; update the Chariox client or kernel so both match."
            ),
        ] {
            let refusal = chariox_relay::protocol::RelayError {
                code: "invalid_request".into(),
                message,
                retryable: false,
            };
            let mapped = map_failure("20A7", LinkFailure::Relay(refusal));
            assert_eq!(mapped.code(), "kernel_incompatible", "{}", mapped.message());
            assert!(!mapped.retryable());
            let rendered = mapped.message();
            assert!(
                rendered.contains("RunShellCommand")
                    && rendered.contains("does not support this request")
                    && rendered.contains("update the Chariox client or kernel"),
                "{rendered}"
            );
            assert!(
                !rendered.contains("new key")
                    && !rendered.contains("Retry")
                    && !rendered.contains("relay")
                    && !rendered.contains("Update the Chariox kernel on that machine"),
                "{rendered}"
            );
        }

    for decrypt_error in [
            "invalid relay request payload",
            "invalid relay request payload: aead::Error",
            "invalid relay request payload: local transport `decrypt relay payload` failed: aead::Error",
            "invalid relay request payload: framed plaintext is cut short",
        ] {
            let refusal = chariox_relay::protocol::RelayError {
                code: "invalid_request".into(),
                message: decrypt_error.into(),
                retryable: false,
            };
            let mapped = map_failure("20A7", LinkFailure::Relay(refusal));
            assert_eq!(mapped.code(), "kernel_unreachable", "{decrypt_error}");
            assert!(mapped.retryable());
            assert!(
                mapped.message().contains("restarted with a new key"),
                "{}",
                mapped.message()
            );
        }
}
