use super::{
    exit_gateway_with_kernel, is_package_digest_mismatch, launched_publication_runtime_message,
    launched_publication_runtime_status, publication_local_url, publication_runtime_error,
    publication_runtime_launch_context, publication_runtime_metadata_preserving_binding,
    publication_runtime_port, publication_runtime_recovery_binding,
    stopped_publication_runtime_metadata, validate_bound_publication_package_digest,
    validate_bound_release, validate_publication_runtime_bind_address,
    validated_deployment_binding, write_publication_caller_claims_config, BoundReleaseDigests,
    PublicationRuntimeLaunchContext, WorkflowPublicationRuntimeProcessStore,
};
use crate::local::BindWorkflowPublicationDeploymentRequest;
use std::fs;
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;

/// What a publication scan may allocate on its own, whatever the number of Rooms.
const SCAN_OVERHEAD: usize = 4096;

#[tokio::test]
async fn disabled_publication_scan_allocates_nothing_per_room() {
    use crate::test_support::allocation::{measured, runtime_with_rooms};
    let (few, many) = (runtime_with_rooms(8), runtime_with_rooms(48));
    let (_, few) = measured(super::stop_disabled_publication_runtimes(&few)).await;
    let (_, many) = measured(super::stop_disabled_publication_runtimes(&many)).await;
    assert!(
        many.allocated <= few.allocated + SCAN_OVERHEAD,
        "the scan allocated {} bytes with 8 Rooms and {} with 48",
        few.allocated,
        many.allocated
    );
}

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
#[tokio::test]
async fn orphaned_deployment_scan_allocates_nothing_per_room() {
    use crate::test_support::allocation::{measured, runtime_with_rooms};
    let (few, many) = (runtime_with_rooms(8), runtime_with_rooms(48));
    let (_, few) = measured(super::remove_orphaned_deployment_copies(&few)).await;
    let (_, many) = measured(super::remove_orphaned_deployment_copies(&many)).await;
    assert!(
        many.allocated <= few.allocated + SCAN_OVERHEAD,
        "the scan allocated {} bytes with 8 Rooms and {} with 48",
        few.allocated,
        many.allocated
    );
}

#[test]
fn launched_publication_runtime_status_cases() {
    {
        eprintln!("case: launched_bound_ingress_runtime_waits_for_endpoint_registration");
        assert_eq!(launched_publication_runtime_status(false, true), "starting");
        assert!(launched_publication_runtime_message(false).contains("endpoint registration"));
    }
    {
        eprintln!("case: launched_local_ingress_runtime_is_running_once_healthy");
        assert_eq!(launched_publication_runtime_status(false, false), "running");
    }
    {
        eprintln!("case: launched_runtime_without_ingress_is_running_without_registration");
        assert_eq!(launched_publication_runtime_status(true, true), "running");
        assert!(launched_publication_runtime_message(true).contains("no ingress endpoint"));
    }
}

#[test]
fn schedule_only_and_app_event_triggers_have_no_ingress() {
    let publication = |kind: &str| -> crate::session::WorkflowPublicationDefinition {
        serde_json::from_value(serde_json::json!({
            "id": "publication-1", "session_id": "session-1", "workflow_id": "workflow-1",
            "endpoint_id": "endpoint-1", "kind": kind, "enabled": true,
            "methods": [], "schedules": [], "watchdogs": [], "recent_runs": [],
            "runtime_logs": [], "created_by_user_id": "user-1", "created_at_ms": 1,
            "updated_at_ms": 1,
        }))
        .expect("publication")
    };
    assert!(super::publication_has_ingress(&publication("ingress")));
    assert!(!super::publication_has_ingress(&publication(
        "schedule_only"
    )));
    assert!(!super::publication_has_ingress(&publication("event_based")));
}

#[test]
fn publication_runtime_port_cases() {
    {
        eprintln!(
            "case: ingress_runtime_port_uses_requested_port_or_the_first_free_one_from_the_default"
        );
        assert_eq!(
            publication_runtime_port("127.0.0.1", Some(43123), false).expect("requested port"),
            43123
        );
        let taken = TcpListener::bind(("127.0.0.1", 0)).expect("test listener should bind");
        let taken_port = taken.local_addr().expect("local address").port();
        let next = super::first_free_runtime_port("127.0.0.1", taken_port).expect("free port");
        assert!(next > taken_port, "a taken port is skipped, got {next}");
        assert!(TcpListener::bind(("127.0.0.1", next)).is_ok());
    }
    {
        eprintln!("case: schedule_only_runtime_port_is_ephemeral_internal_port");
        assert_eq!(
            publication_runtime_port("127.0.0.1", Some(43123), true).unwrap(),
            0
        );
        assert_eq!(
            publication_runtime_port("127.0.0.1", None, true).unwrap(),
            0
        );
    }
}

#[test]
fn a_busy_default_port_does_not_stop_a_start_without_a_requested_port() {
    let ports = (0..3)
        .map(|_| TcpListener::bind(("127.0.0.1", 0)).expect("test listener should bind"))
        .collect::<Vec<_>>();
    let busy = ports
        .iter()
        .map(|listener| listener.local_addr().expect("local address").port())
        .collect::<Vec<_>>();
    let found = super::first_free_runtime_port("127.0.0.1", busy[0]).expect("free port");
    assert!(!busy.contains(&found));
}

#[tokio::test]
async fn publications_started_together_each_get_their_own_free_port() {
    let store = WorkflowPublicationRuntimeProcessStore::default();
    let probe = TcpListener::bind(("127.0.0.1", 0)).expect("probe listener should bind");
    let first = probe.local_addr().expect("local address").port();
    drop(probe);
    // The gateway binds a moment after the kernel chose its port, as a spawned process does.
    let launch = |store: WorkflowPublicationRuntimeProcessStore| async move {
        let _search = store.hold_port_search().await;
        let port = super::first_free_runtime_port("127.0.0.1", first).expect("free port");
        let gateway = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            TcpListener::bind(("127.0.0.1", port)).expect("the chosen port is still free")
        });
        while tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err()
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        (port, gateway)
    };

    let ((a, gateway_a), (b, gateway_b)) = tokio::join!(launch(store.clone()), launch(store));

    assert_ne!(a, b);
    gateway_a.await.expect("first gateway bound");
    gateway_b.await.expect("second gateway bound");
}

#[test]
fn no_free_port_in_the_search_range_gives_plain_sentence() {
    let error = super::first_free_runtime_port_in("127.0.0.1", 3000, 0, &|_| false)
        .expect_err("nothing is free");
    assert!(
        error.to_string().contains("No free port on this machine."),
        "{error}"
    );
}

#[test]
fn ingress_runtime_local_url_points_to_gateway_root() {
    assert_eq!(
        publication_local_url("127.0.0.1", 43123),
        "http://127.0.0.1:43123/"
    );
}

#[test]
fn ingress_runtime_rejects_zero_port() {
    let error = validate_publication_runtime_bind_address("127.0.0.1", 0, false)
        .expect_err("ingress port 0 should be rejected");
    assert!(
        error
            .to_string()
            .contains("That port is not valid on this machine."),
        "{error}"
    );
}

#[test]
fn bind_cases() {
    {
        eprintln!("case: ingress_runtime_rejects_occupied_port");
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("test listener should bind");
        let port = listener.local_addr().expect("local addr").port();
        let error = validate_publication_runtime_bind_address("127.0.0.1", port, false)
            .expect_err("occupied ingress port should be rejected");
        assert!(
            error
                .to_string()
                .contains("That port is already in use on this machine."),
            "{error}"
        );
    }
    {
        eprintln!("case: schedule_only_runtime_skips_ingress_port_check");
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("test listener should bind");
        let port = listener.local_addr().expect("local addr").port();
        validate_publication_runtime_bind_address("127.0.0.1", port, true)
            .expect("schedule-only runtime has no ingress bind");
    }
}

#[test]
fn deployment_binding_requires_setup_scoped_idempotency_and_digest() {
    let mut request = BindWorkflowPublicationDeploymentRequest {
            session_id: "session-1".to_string(),
            publication_ref: "publication-1".to_string(),
            setup_id: "setup-1".to_string(),
            operation_key: "deployment-setup:setup-1:runtime".to_string(),
            deployment_id: "deployment-1".to_string(),
            environment_id: "environment-1".to_string(),
            release_id: "release-1".to_string(),
            package_digest: format!("sha256:{}", "a".repeat(64)),
            desired_revision: 7,
            caller_claims_public_key_pem: "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEA/pMgE2dD4Y9eL57S6f9+lve+T2A4M0ueD5GmOZfHjkI=\n-----END PUBLIC KEY-----\n".to_string(),
        };
    let binding = validated_deployment_binding(&request).expect("valid binding should pass");
    let config_path = write_publication_caller_claims_config(&binding)
        .expect("public verifier config should be created");
    let metadata = fs::metadata(&config_path).expect("public verifier config metadata");
    assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    let config = fs::read_to_string(&config_path).expect("public verifier config");
    assert!(config.contains("\"deployment_id\":\"deployment-1\""));
    assert!(config.contains("\"environment_id\":\"environment-1\""));
    assert!(config.contains("\"public_key_pem\""));
    assert!(!config.contains("secret"));
    fs::remove_file(config_path).expect("public verifier config should be removable");

    request.operation_key = "deployment-setup:other:runtime".to_string();
    assert!(validated_deployment_binding(&request)
        .expect_err("foreign setup key should fail")
        .to_string()
        .contains("operation_key"));
    request.operation_key = "deployment-setup:setup-1:runtime".to_string();
    request.package_digest = "sha256:ABC".to_string();
    assert!(validated_deployment_binding(&request)
        .expect_err("malformed digest should fail")
        .to_string()
        .contains("lowercase sha256"));
    request.package_digest = format!("sha256:{}", "a".repeat(64));
    request.caller_claims_public_key_pem = "not-a-public-key".to_string();
    assert!(validated_deployment_binding(&request)
        .expect_err("non-Ed25519 public key should fail")
        .to_string()
        .contains("canonical Ed25519"));
}

#[test]
fn publication_runtime_package_kernel_url_cases() {
    {
        eprintln!("case: bound_deployment_digest_validation_uses_a_portable_kernel_url");
        assert_eq!(
            super::publication_runtime_package_kernel_url(
                "ws://127.0.0.1:43118",
                Some(&format!("sha256:{}", "a".repeat(64))),
            ),
            None,
        );
    }
    {
        eprintln!("case: direct_runtime_digest_validation_keeps_its_requested_kernel_url");
        assert_eq!(
            super::publication_runtime_package_kernel_url("ws://127.0.0.1:43118", None),
            Some("ws://127.0.0.1:43118".to_string()),
        );
    }
}

#[test]
fn bound_runtime_restart_requires_the_deployed_package_digest() {
    assert!(validate_bound_publication_package_digest("sha256:exact", "sha256:exact").is_ok());
    let error = validate_bound_publication_package_digest("sha256:exact", "sha256:changed")
        .expect_err("changed source must require a fresh deployment binding");
    assert!(error.contains("no longer matches the bound deployment"));
    assert!(error.contains("rebind the deployment before restarting"));
}

#[test]
fn a_release_with_recorded_inputs_verifies_across_kernel_template_changes() {
    let mut publication: crate::session::WorkflowPublicationDefinition =
        serde_json::from_value(serde_json::json!({
            "id": "publication-1", "session_id": "session-1", "workflow_id": "workflow-1",
            "endpoint_id": "endpoint-1", "kind": "event_based", "enabled": true,
            "methods": [], "schedules": [], "watchdogs": [], "recent_runs": [],
            "runtime_logs": [], "created_by_user_id": "user-1", "created_at_ms": 1,
            "updated_at_ms": 1,
        }))
        .expect("publication");
    let digests = |package: &str, inputs: &str| BoundReleaseDigests {
        package: package.to_string(),
        inputs: inputs.to_string(),
    };
    // Before protocol 378 a release verifies by its whole package digest.
    assert!(validate_bound_release(
        &publication,
        "sha256:release",
        &digests("sha256:upgraded", "sha256:inputs")
    )
    .is_err());
    publication.record_release_inputs("sha256:release", "sha256:inputs");
    // A kernel upgrade changes the templates, not the workflow's inputs.
    assert_eq!(
        validate_bound_release(
            &publication,
            "sha256:release",
            &digests("sha256:upgraded", "sha256:inputs")
        ),
        Ok(())
    );
    let error = validate_bound_release(
        &publication,
        "sha256:release",
        &digests("sha256:release", "sha256:edited"),
    )
    .expect_err("changed workflow inputs must require a fresh deployment binding");
    assert!(error.contains("no longer matches the bound deployment"));
    assert!(error.contains("sha256:edited"));
}

#[test]
fn runtime_status_metadata_preserves_the_durable_cloud_binding() {
    let publication = crate::session::WorkflowPublicationDefinition::new(
        "publication-1",
        "session-1",
        "workflow-1",
        "endpoint-1",
        None,
        Some("published".to_string()),
        "ingress",
        Some("/".to_string()),
        vec!["GET".to_string()],
        None,
        None,
        None,
        None,
        Some("async".to_string()),
        None,
        None,
        "owner-1",
    );
    let mut publication = publication;
    publication.mark_served(
        "running",
        "https://relay.example.test/display/publication-1/",
        serde_json::json!({
            "kind": "tunnel",
            "expires_at_ms": 123,
            "binding": {
                "setup_id": "setup-1",
                "operation_key": "deployment-setup:setup-1:runtime",
                "deployment_id": "deployment-1",
                "environment_id": "environment-1",
                "release_id": "release-1",
                "package_digest": format!("sha256:{}", "a".repeat(64)),
                "desired_revision": 7,
                "caller_claims_public_key_pem": "public-key",
            },
        }),
    );

    let metadata = stopped_publication_runtime_metadata(&publication, false);

    assert_eq!(metadata["kind"], "local_runtime");
    assert_eq!(metadata["status"], "stopped");
    assert_eq!(
        metadata.pointer("/binding/deployment_id"),
        Some(&serde_json::json!("deployment-1")),
    );
    assert!(metadata.get("expires_at_ms").is_none());
    assert!(metadata.get("desired_state").is_none());
    assert!(publication_runtime_recovery_binding(&publication).is_some());

    let explicit_stop_metadata = stopped_publication_runtime_metadata(&publication, true);
    assert_eq!(
        explicit_stop_metadata.get("desired_state"),
        Some(&serde_json::json!("stopped")),
    );
    publication.mark_served("stopped", "", explicit_stop_metadata);
    assert!(publication_runtime_recovery_binding(&publication).is_none());
    assert_eq!(
        stopped_publication_runtime_metadata(&publication, false).get("desired_state"),
        Some(&serde_json::json!("stopped")),
    );
    let restarted_metadata = publication_runtime_metadata_preserving_binding(
        &publication,
        serde_json::json!({
            "kind": "local_runtime",
            "status": "running",
        }),
    );
    assert!(restarted_metadata.get("desired_state").is_none());
    assert!(restarted_metadata.get("binding").is_some());
    let launch_context = publication_runtime_launch_context(
        &publication,
        PublicationRuntimeLaunchContext::default(),
    );
    assert_eq!(
        launch_context.cloud_deployment_id.as_deref(),
        Some("deployment-1"),
    );
    let expected_package_digest = format!("sha256:{}", "a".repeat(64));
    assert_eq!(
        launch_context.expected_package_digest.as_deref(),
        Some(expected_package_digest.as_str()),
    );
    assert_eq!(
        launch_context
            .binding
            .as_ref()
            .map(|binding| binding.setup_id.as_str()),
        Some("setup-1"),
    );

    let unbound_publication = crate::session::WorkflowPublicationDefinition::new(
        "publication-2",
        "session-1",
        "workflow-1",
        "endpoint-1",
        None,
        Some("published".to_string()),
        "ingress",
        Some("/".to_string()),
        vec!["GET".to_string()],
        None,
        None,
        None,
        None,
        Some("async".to_string()),
        None,
        None,
        "owner-1",
    );
    assert_eq!(
        stopped_publication_runtime_metadata(&unbound_publication, false),
        serde_json::json!({
            "kind": "local_runtime",
            "status": "stopped",
        }),
    );
}

#[tokio::test]
async fn an_ingressless_gateway_starts_once_it_consumed_its_caller_claims_config() {
    let config = std::env::temp_dir().join(format!(
        "chariox-caller-claims-{}-{}.json",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    // Removed however the test ends.
    struct Cleanup<'a>(&'a std::path::Path);
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            let _ = fs::remove_file(self.0);
        }
    }
    let _cleanup = Cleanup(&config);
    fs::write(&config, "{}").expect("config");
    // The gateway consumes the file after it starts; the kernel waits for that.
    let mut child = crate::process_spawn::async_command("sh")
        .arg("-c")
        .arg(format!("sleep 0.3; rm {}; sleep 5", config.display()))
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("gateway");
    super::wait_for_publication_runtime_start(
        &mut child,
        "127.0.0.1",
        0,
        true,
        Some(&config),
        None,
    )
    .await
    .expect("started once the config is consumed");
    assert!(!config.exists());
    let _ = child.kill().await;

    // A gateway that exits before consuming it failed to start.
    fs::write(&config, "{}").expect("config");
    let mut child = crate::process_spawn::async_command("sh")
        .arg("-c")
        .arg("echo no deployment config >&2; exit 1")
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("gateway");
    let error = super::wait_for_publication_runtime_start(
        &mut child,
        "127.0.0.1",
        0,
        true,
        Some(&config),
        None,
    )
    .await
    .expect_err("exited before starting");
    assert!(error.contains("exited before becoming ready"), "{error}");
    assert!(error.contains("no deployment config"), "{error}");
}

#[tokio::test]
async fn no_ingress_gateway_waits_for_auth_token_consumption_before_reporting_started() {
    let auth_token = std::env::temp_dir().join(format!(
        "chariox-no-ingress-auth-{}.token",
        std::process::id()
    ));
    struct Cleanup<'a>(&'a std::path::Path);
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            let _ = fs::remove_file(self.0);
        }
    }
    let _cleanup = Cleanup(&auth_token);
    fs::write(&auth_token, "secret-token\n").expect("auth token");
    let mut child = crate::process_spawn::async_command("sh")
        .arg("-c")
        .arg(format!("sleep 0.25; rm {}; sleep 5", auth_token.display()))
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("gateway");
    super::wait_for_publication_runtime_start(
        &mut child,
        "127.0.0.1",
        0,
        true,
        None,
        Some(&auth_token),
    )
    .await
    .expect("started only after auth token file is consumed");
    assert!(!auth_token.exists());
    let _ = child.kill().await;

    fs::write(&auth_token, "secret-token\n").expect("auth token");
    let mut child = crate::process_spawn::async_command("sh")
        .arg("-c")
        .arg("echo failed before reading auth token >&2; exit 1")
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("gateway");
    let error = super::wait_for_publication_runtime_start(
        &mut child,
        "127.0.0.1",
        0,
        true,
        None,
        Some(&auth_token),
    )
    .await
    .expect_err("exited before consuming auth token");
    assert!(error.contains("exited before becoming ready"), "{error}");
    assert!(
        error.contains("failed before reading auth token"),
        "{error}"
    );
}

#[test]
fn publication_runtime_kernel_url_defaults_to_canonical_loopback_origin_without_path() {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.kernel_websocket_host = "0.0.0.0".into();
    config.kernel_websocket_port = 43210;
    let app = crate::DaemonApp::bootstrap(config).expect("daemon app");
    let state = crate::runtime::router::CommandRouter::with_interactive_capacity(
        std::sync::Arc::new(tokio::sync::Mutex::new(app)),
        1,
    )
    .runtime_state();
    let url = super::publication_runtime_kernel_url(&state, None);
    assert_eq!(url, "ws://127.0.0.1:43210");
    assert!(
        !url.ends_with("/kernel"),
        "CHARIOX_KERNEL_URL must omit /kernel so consumeKernelLocalAuthTokenFromEnv accepts it: {url}"
    );
}

#[tokio::test]
async fn gateway_exits_when_its_kernel_releases_the_parent_pipe() {
    // Stands in for the gateway: honours the parent-pipe contract by
    // exiting when its stdin closes, and otherwise runs on.
    let mut command = crate::process_spawn::async_command("sh");
    command
        .arg("-c")
        .arg("[ \"$CHARIOX_PUBLICATION_EXIT_ON_STDIN_CLOSE\" = 1 ] || exit 3; cat >/dev/null");
    exit_gateway_with_kernel(&mut command);
    let mut child = command.spawn().expect("spawn gateway stand-in");
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(child.try_wait().expect("inspect gateway").is_none());
    let pid = child.id().expect("gateway pid") as libc::pid_t;
    // The kernel dying closes the pipe exactly as dropping its end does.
    drop(child.stdin.take());
    let status = tokio::time::timeout(std::time::Duration::from_secs(5), child.wait())
        .await
        .unwrap_or_else(|_| {
            unsafe { libc::kill(pid, libc::SIGKILL) };
            panic!("gateway outlived its kernel's pipe");
        })
        .expect("wait for gateway");
    assert!(status.success());
}

#[tokio::test]
async fn deployment_runtime_recovery_uses_bounded_exponential_backoff() {
    let store = WorkflowPublicationRuntimeProcessStore::default();
    assert!(store.recovery_due("publication-1", 100, "sha256:a").await);
    store.record_recovery_failure("publication-1", 100).await;
    assert!(!store.recovery_due("publication-1", 1_099, "sha256:a").await);
    assert!(store.recovery_due("publication-1", 1_100, "sha256:a").await);
    store.record_recovery_failure("publication-1", 1_100).await;
    assert!(!store.recovery_due("publication-1", 3_099, "sha256:a").await);
    assert!(store.recovery_due("publication-1", 3_100, "sha256:a").await);
    store.record_recovery_running("publication-1", 3_100).await;
    assert!(store.recovery_due("publication-1", 3_100, "sha256:a").await);
}

#[tokio::test]
async fn digest_mismatch_recovery_waits_for_a_rebind() {
    let store = WorkflowPublicationRuntimeProcessStore::default();
    store.park_recovery("publication-1", "sha256:a").await;
    assert!(
        !store
            .recovery_due("publication-1", u64::MAX, "sha256:a")
            .await
    );
    assert!(store.recovery_due("publication-1", 0, "sha256:b").await);
    store.record_recovery_failure("publication-1", 0).await;
    assert!(!store.recovery_due("publication-1", 0, "sha256:a").await);
    assert!(
        store
            .recovery_due("publication-1", 60_000, "sha256:a")
            .await
    );

    let mismatch = validate_bound_publication_package_digest("sha256:a", "sha256:b")
        .map_err(|message| publication_runtime_error("start workflow publication runtime", message))
        .unwrap_err();
    assert!(is_package_digest_mismatch(&mismatch));
    assert!(!is_package_digest_mismatch(&publication_runtime_error(
        "start workflow publication runtime",
        "publication gateway exited",
    )));
}

#[tokio::test]
async fn a_recovered_runtime_that_exits_soon_waits_before_relaunching() {
    let store = WorkflowPublicationRuntimeProcessStore::default();
    let stable = super::PUBLICATION_RUNTIME_RECOVERY_STABLE_MS;
    store.record_recovery_launch("publication-1", 100).await;
    // Seen running on a tick, then gone: no immediate relaunch.
    store.record_recovery_running("publication-1", 600).await;
    assert!(!store.recovery_due("publication-1", 1_099, "sha256:a").await);
    assert!(store.recovery_due("publication-1", 1_100, "sha256:a").await);
    // Each launch that does not stay up waits longer.
    store.record_recovery_launch("publication-1", 1_100).await;
    assert!(!store.recovery_due("publication-1", 3_099, "sha256:a").await);
    // Up for the stable period: the backoff is cleared.
    store
        .record_recovery_running("publication-1", 1_100 + stable)
        .await;
    store
        .record_recovery_launch("publication-1", 1_100 + stable)
        .await;
    assert!(
        store
            .recovery_due("publication-1", 2_100 + stable, "sha256:a")
            .await
    );
}

#[test]
fn row3009_resolves_shipped_workflow_publication_gateway_matching_release_manifests_and_fails_plainly(
) {
    let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .expect("workspace root");
    let release_bundle = fs::read_to_string(repo_root.join("scripts/release-bundle.mjs"))
        .expect("read release-bundle.mjs");
    let release_files =
        fs::read_to_string(repo_root.join("deploy/runtime-release/release-files.json"))
            .expect("read release-files.json");
    let extract_quoted = |source: &str, needle: &str| -> String {
        let after = source
            .split_once(needle)
            .unwrap_or_else(|| panic!("missing `{needle}`"))
            .1;
        let start = after.find('\'').expect("opening quote") + 1;
        let rest = &after[start..];
        let end = rest.find('\'').expect("closing quote");
        rest[..end].to_string()
    };
    let gateway_dir = extract_quoted(&release_bundle, "export const AGENT_TRIGGER_GATEWAY = ");
    let gateway_file = extract_quoted(
        &release_bundle,
        "export const WORKFLOW_PUBLICATION_GATEWAY_ENTRY = ",
    );
    let shipped_relative = format!("{gateway_dir}/{gateway_file}");
    let expected_boot_path = format!("/usr/local/{shipped_relative}");
    assert!(
        release_files.contains(&format!(
            r#""name": "{gateway_file}", "path": "{expected_boot_path}", "signed": ["rented", "shared"]"#
        )),
        "the release list must ship {gateway_file} at {expected_boot_path}"
    );

    let temp = crate::test_support::TestTempDir::new("row3009-pub-gateway");
    let kernel = temp.path().join("bin/chariox-kernel");
    let entry = temp.path().join(&shipped_relative);
    fs::create_dir_all(kernel.parent().unwrap()).unwrap();
    fs::create_dir_all(entry.parent().unwrap()).unwrap();
    fs::write(&kernel, "").unwrap();
    fs::write(&entry, "export {};\n").unwrap();

    let resolved =
        super::resolve_workflow_publication_gateway_entry_from(None, Some(&kernel), true)
            .expect("resolve shipped workflow publication gateway");
    assert_eq!(resolved, entry.canonicalize().unwrap());

    fs::remove_file(&entry).unwrap();
    let missing = super::resolve_workflow_publication_gateway_entry_from(None, Some(&kernel), true)
        .expect_err("missing gateway must fail");
    let text = missing.to_string();
    assert!(
        text.contains("This machine's Chariox is incomplete. Update it."),
        "expected plain missing-server sentence, got: {text}"
    );
    assert!(
        !text.contains("chariox-cli")
            && !text.contains("CHARIOX_")
            && !text.contains(&kernel.display().to_string()),
        "failure must contain no command, env var, or path: {text}"
    );

    let busy = super::plain_publication_start_failure("listen EADDRINUSE 127.0.0.1:4123", 4123);
    assert!(busy.contains("That port is already in use on this machine."));
    let crashed = super::plain_publication_start_failure(
        "publication gateway exited before becoming ready with status exit status: 1: /usr/local/bin/node error",
        4123,
    );
    assert!(!crashed.contains("/usr/") && !crashed.contains("exit status"));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn adopted_process_identity_blocks_missing_or_reused_pid() {
    let mut child = crate::process_spawn::async_command("sleep")
        .arg("30")
        .kill_on_drop(true)
        .spawn()
        .expect("spawn dummy process");
    let pid = child.id().expect("child pid");
    let real_identity = super::publication_process_identity(pid)
        .expect("live process must have a verifiable identity marker");

    assert_eq!(
        super::verified_adopted_process(Some(pid), Some(&real_identity)),
        Some(pid)
    );
    assert_eq!(super::verified_adopted_process(Some(pid), None), None);
    assert_eq!(super::verified_adopted_process(Some(pid), Some("")), None);
    assert_eq!(
        super::verified_adopted_process(Some(pid), Some("stale-or-reused-identity")),
        None
    );

    // A mismatched identity (PID reuse) must refuse to signal the live process.
    super::stop_adopted_publication_pid(pid, "stale-or-reused-identity").await;
    assert!(
        child.try_wait().unwrap().is_none(),
        "stop_adopted_publication_pid must not signal a process with a mismatched identity"
    );

    // The matching kernel-persisted identity stops the adopted process cleanly.
    super::stop_adopted_publication_pid(pid, &real_identity).await;
    let status = tokio::time::timeout(std::time::Duration::from_secs(5), child.wait())
        .await
        .expect("matching identity must terminate the adopted process")
        .expect("wait on stopped child");
    assert!(!status.success() || status.code().is_some());
}

#[test]
fn inspect_start_and_endpoint_registration_preserve_recovery_intent_and_process_identity() {
    let mut publication = crate::session::WorkflowPublicationDefinition::new(
        "pub-recover-intent",
        "session-1",
        "wf-1",
        "ep-1",
        None,
        Some("public".to_string()),
        "ingress",
        Some("/".to_string()),
        vec!["GET".to_string()],
        None,
        None,
        None,
        None,
        Some("async".to_string()),
        None,
        None,
        "owner-1",
    );
    let initial = super::publication_runtime_deployment_metadata(
        "running",
        "127.0.0.1",
        4123,
        Some("http://127.0.0.1:4123/"),
        "ws://127.0.0.1:43118",
        Some(4242),
        Some("4242:100:boot-1:pid:[4026531836]"),
        None,
    );
    publication.mark_runtime_status(
        "running",
        Some(Some("http://127.0.0.1:4123/".to_string())),
        Some(initial),
    );
    let running = super::RunningPublicationRuntime {
        process_id: Some(4242),
        process_identity: Some("4242:100:boot-1:pid:[4026531836]".to_string()),
        host: "127.0.0.1".to_string(),
        port: 4123,
        local_url: Some("http://127.0.0.1:4123/".to_string()),
    };

    // Inspect and repeat Start must keep desired_state=running and process_identity.
    for force_running_intent in [false, true] {
        let refreshed = super::running_publication_runtime_metadata(
            &publication,
            &running,
            force_running_intent,
        );
        publication.mark_runtime_status(
            "running",
            Some(Some("http://127.0.0.1:4123/".to_string())),
            Some(refreshed),
        );
        assert_eq!(
            publication
                .deployment()
                .and_then(|d| d.get("desired_state"))
                .and_then(serde_json::Value::as_str),
            Some("running")
        );
        assert_eq!(
            publication
                .deployment()
                .and_then(|d| d.get("process_identity"))
                .and_then(serde_json::Value::as_str),
            Some("4242:100:boot-1:pid:[4026531836]")
        );
    }

    // Periodic endpoint registration changes `kind` to "local" or "tunnel"; recovery intent
    // and process identity must remain intact so exit reconciliation and restart recovery work.
    for kind in ["local", "tunnel"] {
        let mut endpoint_deployment = publication
            .deployment()
            .and_then(serde_json::Value::as_object)
            .cloned()
            .unwrap();
        endpoint_deployment.insert("kind".to_string(), serde_json::json!(kind));
        endpoint_deployment.insert(
            "url".to_string(),
            serde_json::json!("http://127.0.0.1:4123/"),
        );
        endpoint_deployment.insert(
            "local_url".to_string(),
            serde_json::json!("http://127.0.0.1:4123/"),
        );
        publication.mark_served(
            "running",
            "http://127.0.0.1:4123/",
            serde_json::Value::Object(endpoint_deployment),
        );
        assert!(
            super::local_publication_wants_running(&publication),
            "publication must still want running after Inspect + Start + endpoint registration ({kind})"
        );
        assert_eq!(
            super::saved_local_publication_endpoint(&publication),
            (
                "127.0.0.1".to_string(),
                Some(4123),
                Some(4242),
                Some("4242:100:boot-1:pid:[4026531836]".to_string()),
            )
        );
    }
}
