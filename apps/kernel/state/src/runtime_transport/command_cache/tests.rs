// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use crate::local::{
    AppWorkerAction, ControlAppWorkerRequest, ListSessionsRequest,
    RequestCredentialEnrollmentInteractionRequest, RequestNativeProviderTurnInteractionRequest,
    RespondToInteractionRequest, UninstallAppRequest,
};

#[test]
fn owner_vault_responses_never_enter_command_caches() {
    for action in [
        serde_json::json!({"action":"create","name":"fixture","kind":"Password","use_binding":{"target":{"kind":"site","origin":"https://example.test"},"value_kind":"secret"},"value":"fixture"}),
        serde_json::json!({"action":"generate","name":"fixture","kind":"Password","use_binding":{"target":{"kind":"site","origin":"https://example.test"},"value_kind":"secret"}}),
        serde_json::json!({"action":"reveal","id":"fixture"}),
        serde_json::json!({"action":"activity","id":"fixture"}),
        serde_json::json!({"action":"replace","id":"fixture","value":"fixture"}),
        serde_json::json!({"action":"delete","id":"fixture"}),
    ] {
        let request: LocalDaemonRequest =
            serde_json::from_value(serde_json::json!({"OwnerVault":action})).unwrap();
        assert!(!request_is_cacheable(&request));
        assert!(!should_persist_completed_result(
            &CommandResultCache::fingerprint_for_test(&request)
        ));
    }
}

/// A replay of these runs them again (no cache entry, no request-id ledger),
/// so the kernel client never resends one once written. Its list and this one
/// must name the same requests.
#[test]
fn requests_a_replay_runs_again_are_the_ones_the_kernel_client_never_resends() {
    let control = LocalDaemonRequest::ControlAppWorker(ControlAppWorkerRequest {
        installation_id: "todo".to_string(),
        action: AppWorkerAction::Restart,
    });
    let uninstall = LocalDaemonRequest::UninstallApp(UninstallAppRequest {
        installation_id: "todo".to_string(),
        expected_generation: "3".to_string(),
        delete_data: false,
    });
    assert!(!request_is_cacheable(&control));
    assert!(!request_is_cacheable(&uninstall));
    for request in [
        serde_json::json!({"OpenUserAppView":{"installation_id":"todo","host":"client_native"}}),
        serde_json::json!({"ClientAppView":{"Open":{"installation_id":"installed"}}}),
        serde_json::json!({"CallUserAppView":{"view_id":"user-app-fixture","method":"increment","input":{}}}),
        // The result carries a relay token; a replay creates another link.
        serde_json::json!({"CreateTerminalPairingLink":{}}),
        // MP-11 A07: owner hand-off input is physical and never replayed.
        serde_json::json!({"RespondToHandoff":{"session_id":"s","interaction_id":"handoff-o","action":{"kind":"enter_value","value":"fixture"}}}),
        serde_json::json!({"OwnerVault":{"action":"reveal","id":"fixture"}}),
    ] {
        let request: LocalDaemonRequest = serde_json::from_value(request).unwrap();
        assert!(!request_is_cacheable(&request));
    }
    let client = include_str!("../../../../../../packages/kernel-client/src/ipc.ts");
    let listed = client
        .split_once("KERNEL_REQUESTS_RUN_AGAIN_ON_REPLAY = new Set([")
        .and_then(|(_, rest)| rest.split_once("])"))
        .map(|(names, _)| {
            names
                .split(',')
                .map(|name| name.trim().trim_matches('"'))
                .filter(|name| !name.is_empty())
                .collect::<Vec<_>>()
        })
        .expect("the kernel client lists the requests it never resends");
    assert_eq!(
        listed,
        [
            "ControlAppWorker",
            "UninstallApp",
            "OpenUserAppView",
            "ClientAppView",
            "CallUserAppView",
            "RespondToHandoff",
            "CreateTerminalPairingLink",
            "OwnerVault"
        ]
    );
}

#[test]
fn an_account_binding_is_never_answered_from_the_cache() {
    // A cached answer could outlive a revoked binding.
    for request in [
        serde_json::json!({"GrantAppAccount":{"installation_id":"github","account":"work","credential":"github","vault_credential_id":"cpy-1","allow":"read"}}),
        serde_json::json!({"RevokeAppAccount":{"installation_id":"github","account":"work"}}),
    ] {
        let request: LocalDaemonRequest = serde_json::from_value(request).unwrap();
        assert!(!request_is_cacheable(&request));
    }
}

#[test]
fn command_cache_stores_shared_serialized_byte_arrays() {
    let byte_count = 64 * 1024;
    let value = serde_json::to_value(vec![7_u8; byte_count]).expect("bytes should serialize");
    let result = persistent_result_for_test(
        "bytes",
        CommandResultCache::fingerprint_from_bytes_for_test(b"bytes"),
        1,
        Some(value.clone()),
    )
    .result;
    let serialized = serde_json::to_string(&value).unwrap();
    assert_eq!(result.response.as_ref().unwrap().get(), serialized);
    assert_eq!(*result.response_value(), Some(value));
    assert!(cached_command_result_memory_bytes("bytes", &result) < serialized.len() as u64 + 1024);
    let cloned = result.clone();
    assert!(Arc::ptr_eq(
        result.response.as_ref().unwrap(),
        cloned.response.as_ref().unwrap()
    ));
    let persisted = serde_json::to_string(&result).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&persisted).unwrap()["response"],
        serde_json::from_str::<Value>(&serialized).unwrap()
    );
    let restored: CachedCommandResult = serde_json::from_str(&persisted).unwrap();
    assert_eq!(*restored.response_value(), *result.response_value());
}

#[test]
fn interaction_requests_use_volatile_command_deduplication() {
    let helper_request = LocalDaemonRequest::RequestCredentialEnrollmentInteraction(
        RequestCredentialEnrollmentInteractionRequest {
            session_id: "session-1".to_string(),
            agent_id: "agent-1".to_string(),
            enrollment_id: "enrollment-1".to_string(),
            profile_id: "profile-1".to_string(),
            target_version: 1,
            provider_authorization_url: "https://claude.com/oauth/authorize?state=opaque"
                .to_string(),
            timeout_sec: Some(30),
        },
    );
    let native_request = LocalDaemonRequest::RequestNativeProviderTurnInteraction(
        RequestNativeProviderTurnInteractionRequest::allow_deny(
            "session-1",
            "agent-1",
            "interaction-1",
            Some("Approve?".to_string()),
            "Approve?".to_string(),
            Some(30),
            crate::session::NativeInteractionOrigin::ProviderStartup {
                provider_run_id: "provider-run-native-test".into(),
            },
        ),
    );
    let response_request = LocalDaemonRequest::RespondToInteraction(RespondToInteractionRequest {
        session_id: "session-1".to_string(),
        interaction_id: "interaction-1".to_string(),
        choice_id: "submit_callback".to_string(),
        custom_reply: Some("secret-callback".to_string()),
        username: None,
        passkey: None,
        passkey_remember_minutes: None,
        files: None,
    });

    for request in [&helper_request, &native_request, &response_request] {
        assert!(request_is_cacheable(request));
        assert!(!should_persist_completed_result(
            &CommandResultCache::fingerprint_for_test(request),
        ));
    }
}

#[tokio::test]
async fn result_file_is_owner_only_when_created_and_when_loaded() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &PathBuf| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let path = temp_cache_path("owner-only");
    let cache = CommandResultCache::new_with_persistent_path(path.clone())
        .expect("persistent cache should initialize");
    let request = LocalDaemonRequest::ListSessions(ListSessionsRequest);
    let fingerprint = CommandResultCache::fingerprint_for_test(&request);
    assert!(matches!(
        cache.reserve("one", &fingerprint).await,
        CommandReservation::Dispatch
    ));
    cache
        .complete(
            "one".into(),
            fingerprint,
            &KernelOutgoingFrame::Response {
                kernel: None,
                request_id: "one".into(),
                response: Box::new(Some(serde_json::json!({"ok": true}))),
                error: None,
            },
        )
        .await;
    assert_eq!(mode(&path), 0o600);

    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    drop(cache);
    CommandResultCache::new_with_persistent_path(path.clone()).expect("cache reloads");
    assert_eq!(mode(&path), 0o600);
    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn pending_interaction_replay_waits_for_one_volatile_result() {
    let path = temp_cache_path("pending-interaction-replay");
    let cache = CommandResultCache::new_with_persistent_path(path.clone())
        .expect("persistent cache should initialize");
    let request = LocalDaemonRequest::RequestNativeProviderTurnInteraction(
        RequestNativeProviderTurnInteractionRequest::allow_deny(
            "session-1",
            "agent-1",
            "interaction-1",
            Some("Approve?".to_string()),
            "Approve?".to_string(),
            Some(30),
            crate::session::NativeInteractionOrigin::ProviderStartup {
                provider_run_id: "provider-run-native-test".into(),
            },
        ),
    );
    let fingerprint = CommandResultCache::fingerprint_for_test(&request);

    assert!(matches!(
        cache.reserve("interaction-command", &fingerprint).await,
        CommandReservation::Dispatch
    ));
    let replay = match cache.reserve("interaction-command", &fingerprint).await {
        CommandReservation::Wait(wait) => wait,
        _ => panic!("transport replay should wait for the original interaction"),
    };
    let response = serde_json::json!({
        "NativeProviderInteractionResolved": {
            "resolution": {
                "status": "resolved",
                "choice_id": "allow_once",
                "reply": "allow"
            }
        }
    });
    let frame = KernelOutgoingFrame::Response {
        kernel: None,
        request_id: "interaction-attempt-1".to_string(),
        response: Box::new(Some(response.clone())),
        error: None,
    };

    cache
        .complete(
            "interaction-command".to_string(),
            fingerprint.clone(),
            &frame,
        )
        .await;
    let replayed = replay.await.expect("interaction replay should resolve");
    assert_eq!(*replayed.response_value(), Some(response));
    assert!(fs::read_to_string(&path).unwrap_or_default().is_empty());

    let restored = CommandResultCache::new_with_persistent_path(path.clone())
        .expect("persistent cache should reload");
    assert!(matches!(
        restored.reserve("interaction-command", &fingerprint).await,
        CommandReservation::Dispatch
    ));

    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn persistent_command_cache_recovers_completed_results() {
    let path = temp_cache_path("recover-completed");
    let request = LocalDaemonRequest::ListSessions(ListSessionsRequest);
    let fingerprint = CommandResultCache::fingerprint_for_test(&request);
    let cache = CommandResultCache::new_with_persistent_path(path.clone())
        .expect("persistent cache should initialize");
    cache
        .insert_completed_for_test(
            "command-1".to_string(),
            fingerprint.clone(),
            Some(serde_json::json!({"ok": true})),
        )
        .await;

    let restored = CommandResultCache::new_with_persistent_path(path.clone())
        .expect("persistent cache should reload");
    let wait = match restored.reserve("command-1", &fingerprint).await {
        CommandReservation::Wait(wait) => wait,
        _ => panic!("completed command should be replayable after reload"),
    };
    let result = wait.await.expect("cached result should resolve");
    assert_eq!(
        *result.response_value(),
        Some(serde_json::json!({"ok": true}))
    );

    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn persistent_command_cache_rejects_conflicting_reuse_after_reload() {
    let path = temp_cache_path("reject-conflict");
    let first = CommandResultCache::fingerprint_from_bytes_for_test(b"first");
    let second = CommandResultCache::fingerprint_from_bytes_for_test(b"second");
    let cache = CommandResultCache::new_with_persistent_path(path.clone())
        .expect("persistent cache should initialize");
    cache
        .insert_completed_for_test(
            "command-1".to_string(),
            first.clone(),
            Some(serde_json::json!({"ok": true})),
        )
        .await;

    let restored = CommandResultCache::new_with_persistent_path(path.clone())
        .expect("persistent cache should reload");
    match restored.reserve("command-1", &second).await {
        CommandReservation::Conflict(detail) => {
            assert_eq!(detail.prior_command_type, "test");
            assert!(!detail.in_flight);
            assert!(detail.prior_at_ms > 0);
            let msg = detail.format_message("command-1");
            assert!(msg.contains("`test`"), "{msg}");
            assert!(msg.contains("recorded at ") && msg.contains("Z)"), "{msg}");
            assert!(
                msg.contains("retry with a fresh unique command_id"),
                "{msg}"
            );
        }
        _ => panic!("expected CommandReservation::Conflict"),
    }

    // In-flight conflict also names the earlier command kind, start time, and next step.
    assert!(matches!(
        restored.reserve("in-flight-1", &first).await,
        CommandReservation::Dispatch
    ));
    match restored.reserve("in-flight-1", &second).await {
        CommandReservation::Conflict(detail) => {
            assert_eq!(detail.prior_command_type, "test");
            assert!(detail.in_flight);
            assert!(detail.prior_at_ms > 0);
            let msg = detail.format_message("in-flight-1");
            assert!(msg.contains("`test`"), "{msg}");
            assert!(msg.contains("started at ") && msg.contains("Z)"), "{msg}");
            assert!(
                msg.contains("retry with a fresh unique command_id"),
                "{msg}"
            );
        }
        _ => panic!("expected in-flight CommandReservation::Conflict"),
    }

    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn persistent_command_cache_compacts_to_retention_limit() {
    let path = temp_cache_path("compact-retention");
    let cache = CommandResultCache::new_with_persistent_path(path.clone())
        .expect("persistent cache should initialize");
    for index in 0..(COMMAND_RESULT_CACHE_LIMIT + 8) {
        let fingerprint = CommandResultCache::fingerprint_from_bytes_for_test(
            format!("request-{index}").as_bytes(),
        );
        cache
            .insert_completed_for_test(
                format!("command-{index}"),
                fingerprint,
                Some(serde_json::json!({ "index": index })),
            )
            .await;
    }
    assert_eq!(cache.completed_count().await, COMMAND_RESULT_CACHE_LIMIT);

    let restored = CommandResultCache::new_with_persistent_path(path.clone())
        .expect("persistent cache should reload");
    assert_eq!(restored.completed_count().await, COMMAND_RESULT_CACHE_LIMIT);

    let first_fingerprint = CommandResultCache::fingerprint_from_bytes_for_test(b"request-0");
    assert!(matches!(
        restored.reserve("command-0", &first_fingerprint).await,
        CommandReservation::Dispatch
    ));
    let retained_fingerprint = CommandResultCache::fingerprint_from_bytes_for_test(b"request-8");
    assert!(matches!(
        restored.reserve("command-8", &retained_fingerprint).await,
        CommandReservation::Wait(_)
    ));

    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn persistent_command_cache_defers_disk_compaction_after_memory_eviction() {
    let path = temp_cache_path("defer-eviction-compaction");
    let cache = CommandResultCache::new_with_persistent_path(path.clone())
        .expect("persistent cache should initialize");
    let completed = COMMAND_RESULT_CACHE_LIMIT + 8;
    for index in 0..completed {
        cache
            .insert_completed_for_test(
                format!("command-{index}"),
                CommandResultCache::fingerprint_from_bytes_for_test(
                    format!("request-{index}").as_bytes(),
                ),
                Some(serde_json::json!({ "index": index })),
            )
            .await;
    }

    let persisted = fs::read_to_string(&path).expect("persistent cache should exist");
    assert_eq!(
        persisted.lines().count(),
        completed,
        "memory eviction must not rewrite the full disk snapshot on every completion"
    );

    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn persistent_command_cache_compacts_by_age_on_load() {
    let path = temp_cache_path("compact-age");
    let now_ms = crate::session::unix_epoch_ms();
    let old = persistent_result_for_test(
        "command-old",
        CommandResultCache::fingerprint_from_bytes_for_test(b"old"),
        now_ms.saturating_sub(10_000),
        Some(serde_json::json!({ "value": "old" })),
    );
    let fresh = persistent_result_for_test(
        "command-fresh",
        CommandResultCache::fingerprint_from_bytes_for_test(b"fresh"),
        now_ms,
        Some(serde_json::json!({ "value": "fresh" })),
    );
    rewrite_persistent_results(&path, &[old, fresh]).expect("cache fixture should write");
    let retention = CommandResultRetentionPolicy {
        at_most_once: false,
        max_entries: COMMAND_RESULT_CACHE_LIMIT,
        max_memory_bytes: COMMAND_RESULT_CACHE_MAX_MEMORY_BYTES,
        max_total_bytes: None,
        max_age_ms: Some(1_000),
        receipt_window_ms: APP_RECEIPT_RETENTION_MS,
    };

    let cache = CommandResultCache::new_with_persistent_path_and_retention(path.clone(), retention)
        .expect("persistent cache should reload");

    assert_eq!(cache.completed_count().await, 1);
    let old_fingerprint = CommandResultCache::fingerprint_from_bytes_for_test(b"old");
    assert!(matches!(
        cache.reserve("command-old", &old_fingerprint).await,
        CommandReservation::Dispatch
    ));
    let fresh_fingerprint = CommandResultCache::fingerprint_from_bytes_for_test(b"fresh");
    assert!(matches!(
        cache.reserve("command-fresh", &fresh_fingerprint).await,
        CommandReservation::Wait(_)
    ));
    let stored = fs::read_to_string(&path).expect("compacted cache should exist");
    assert!(!stored.contains("command-old"));
    assert!(stored.contains("command-fresh"));

    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn persistent_command_cache_compacts_by_total_bytes() {
    let path = temp_cache_path("compact-bytes");
    let first_fingerprint = CommandResultCache::fingerprint_from_bytes_for_test(b"first");
    let second_fingerprint = CommandResultCache::fingerprint_from_bytes_for_test(b"second");
    let third_fingerprint = CommandResultCache::fingerprint_from_bytes_for_test(b"third");
    let first_response = Some(serde_json::json!({ "payload": "x".repeat(120) }));
    let second_response = Some(serde_json::json!({ "payload": "y".repeat(120) }));
    let third_response = Some(serde_json::json!({ "payload": "z".repeat(120) }));
    let second_entry = persistent_result_for_test(
        "command-second",
        second_fingerprint.clone(),
        crate::session::unix_epoch_ms(),
        second_response.clone(),
    );
    let retention = CommandResultRetentionPolicy {
        at_most_once: false,
        max_entries: COMMAND_RESULT_CACHE_LIMIT,
        max_memory_bytes: COMMAND_RESULT_CACHE_MAX_MEMORY_BYTES,
        max_total_bytes: Some(
            persistent_result_jsonl_bytes(&second_entry).expect("entry should serialize"),
        ),
        max_age_ms: None,
        receipt_window_ms: APP_RECEIPT_RETENTION_MS,
    };
    let cache = CommandResultCache::new_with_persistent_path_and_retention(path.clone(), retention)
        .expect("persistent cache should initialize");
    cache
        .insert_completed_for_test(
            "command-first".to_string(),
            first_fingerprint.clone(),
            first_response,
        )
        .await;
    cache
        .insert_completed_for_test(
            "command-second".to_string(),
            second_fingerprint.clone(),
            second_response,
        )
        .await;

    let stored = fs::read_to_string(&path).expect("cache should exist");
    assert!(
        stored.contains("command-first"),
        "disk compaction may be deferred until file growth is material"
    );
    assert!(matches!(
        cache.reserve("command-first", &first_fingerprint).await,
        CommandReservation::Wait(_)
    ));
    assert!(matches!(
        cache.reserve("command-second", &second_fingerprint).await,
        CommandReservation::Wait(_)
    ));

    cache
        .insert_completed_for_test(
            "command-third".to_string(),
            third_fingerprint.clone(),
            third_response,
        )
        .await;

    let stored = fs::read_to_string(&path).expect("cache should exist");
    assert!(
        stored.len() as u64
            <= retention.max_total_bytes.unwrap()
                * COMMAND_RESULT_COMPACTION_FILE_GROWTH_MULTIPLIER,
        "cache should compact once file growth crosses the byte budget multiplier: {stored}"
    );
    assert!(!stored.contains("command-first"));
    assert!(!stored.contains("command-second"));
    assert!(stored.contains("command-third"));

    // Disk retention must not evict valid replay entries from the live memory cache.
    assert!(matches!(
        cache.reserve("command-first", &first_fingerprint).await,
        CommandReservation::Wait(_)
    ));
    assert!(matches!(
        cache.reserve("command-second", &second_fingerprint).await,
        CommandReservation::Wait(_)
    ));
    assert!(matches!(
        cache.reserve("command-third", &third_fingerprint).await,
        CommandReservation::Wait(_)
    ));

    // A restart restores only the disk-retained tail.
    let restored =
        CommandResultCache::new_with_persistent_path_and_retention(path.clone(), retention)
            .expect("persistent cache should reload");
    assert!(matches!(
        restored.reserve("command-first", &first_fingerprint).await,
        CommandReservation::Dispatch
    ));
    assert!(matches!(
        restored
            .reserve("command-second", &second_fingerprint)
            .await,
        CommandReservation::Dispatch
    ));
    assert!(matches!(
        restored.reserve("command-third", &third_fingerprint).await,
        CommandReservation::Wait(_)
    ));

    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn persistent_command_cache_drops_oversized_records_on_load() {
    let dir = crate::test_support::TestTempDir::new("drop-oversized-records");
    let path = dir.path().join("command-results.jsonl");
    let oversized_fingerprint = CommandResultCache::fingerprint_from_bytes_for_test(b"huge");
    let small_fingerprint = CommandResultCache::fingerprint_from_bytes_for_test(b"small");
    let oversized_payload = "x".repeat(COMMAND_RESULT_CACHE_MAX_PERSISTED_RECORD_BYTES as usize);
    let oversized = persistent_result_for_test(
        "command-huge",
        oversized_fingerprint.clone(),
        crate::session::unix_epoch_ms(),
        Some(serde_json::json!({
            "payload": oversized_payload
        })),
    );
    let small = persistent_result_for_test(
        "command-small",
        small_fingerprint.clone(),
        crate::session::unix_epoch_ms(),
        Some(serde_json::json!({"ok": true})),
    );
    rewrite_persistent_results(&path, &[oversized, small]).expect("cache fixture should write");

    let cache = CommandResultCache::new_with_persistent_path(path.clone())
        .expect("persistent cache should initialize");

    let CommandReservation::Wait(rx) = cache.reserve("command-huge", &oversized_fingerprint).await
    else {
        panic!("oversized recovered command must be fenced instead of re-dispatched");
    };
    let cached = rx.await.expect("fenced oversized command result frame");
    assert_eq!(*cached.response_value(), None);
    let error = cached
        .error
        .expect("fenced oversized command must answer with an error");
    assert_eq!(error.code, "command_result_lost");
    assert!(!error.retryable);
    assert!(matches!(
        cache.reserve("command-small", &small_fingerprint).await,
        CommandReservation::Wait(_)
    ));
    let stored = fs::read_to_string(&path).expect("compacted cache should exist");
    assert!(stored.contains("command-huge"));
    assert!(stored.contains("\"result_lost\":true"));
    assert!(!stored.contains(&oversized_payload));
    assert!(stored.contains("command-small"));
}

#[tokio::test]
async fn persistent_command_cache_does_not_persist_oversized_results() {
    let path = temp_cache_path("skip-oversized-persist");
    let fingerprint = CommandResultCache::fingerprint_from_bytes_for_test(b"huge-result");
    let cache = CommandResultCache::new_with_persistent_path(path.clone())
        .expect("persistent cache should initialize");
    cache
        .insert_completed_for_test(
            "command-huge".to_string(),
            fingerprint.clone(),
            Some(serde_json::json!({
                "payload": "x".repeat(
                    COMMAND_RESULT_CACHE_MAX_PERSISTED_RECORD_BYTES as usize
                )
            })),
        )
        .await;

    assert!(matches!(
        cache.reserve("command-huge", &fingerprint).await,
        CommandReservation::Wait(_)
    ));
    let restored = CommandResultCache::new_with_persistent_path(path.clone())
        .expect("persistent cache should reload");
    assert!(matches!(
        restored.reserve("command-huge", &fingerprint).await,
        CommandReservation::Dispatch
    ));

    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn persistent_command_cache_never_writes_an_own_machine_enrollment_code() {
    let path = temp_cache_path("own-machine-enrollment-not-persisted");
    let mut fingerprint = CommandResultCache::fingerprint_from_bytes_for_test(b"enroll");
    fingerprint.command_type = "machine.enroll".to_string();
    let cache = CommandResultCache::new_with_persistent_path(path.clone())
        .expect("persistent cache should initialize");
    cache
        .insert_completed_for_test(
            "command-enroll".to_string(),
            fingerprint.clone(),
            Some(serde_json::json!({ "command": "printf '%s\\n' ket_one-time-code" })),
        )
        .await;

    let stored = fs::read_to_string(&path).unwrap_or_default();
    assert!(
        !stored.contains("ket_one-time-code"),
        "the enrollment code reached the command result file"
    );

    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn command_cache_byte_bounds_oversized_non_persisted_results_in_memory() {
    let path = temp_cache_path("byte-bound-oversized-memory-results");
    let retention = CommandResultRetentionPolicy {
        at_most_once: false,
        max_entries: 512,
        max_memory_bytes: 700_000,
        max_total_bytes: None,
        max_age_ms: None,
        receipt_window_ms: APP_RECEIPT_RETENTION_MS,
    };
    let cache = CommandResultCache::new_with_persistent_path_and_retention(path.clone(), retention)
        .expect("cache should initialize");
    let first = CommandResultCache::fingerprint_from_bytes_for_test(b"large-first");
    let second = CommandResultCache::fingerprint_from_bytes_for_test(b"large-second");

    cache
        .insert_completed_for_test(
            "command-large-first".to_string(),
            first.clone(),
            Some(serde_json::json!({ "payload": "x".repeat(400_000) })),
        )
        .await;
    cache
        .insert_completed_for_test(
            "command-large-second".to_string(),
            second.clone(),
            Some(serde_json::json!({ "payload": "y".repeat(400_000) })),
        )
        .await;

    assert!(matches!(
        cache.reserve("command-large-first", &first).await,
        CommandReservation::Dispatch
    ));
    cache.forget_pending("command-large-first").await;
    assert!(matches!(
        cache.reserve("command-large-second", &second).await,
        CommandReservation::Wait(_)
    ));
    assert!(fs::read_to_string(&path).unwrap_or_default().is_empty());

    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn persistent_command_cache_ignores_malformed_lines() {
    let dir = crate::test_support::TestTempDir::new("ignore-malformed");
    let path = dir.path().join("command-results.jsonl");
    fs::write(
            &path,
            [
                "{not json}",
                r#"{"command_id":"command-1","result":{"response":{"ok":true},"error":null,"fingerprint":{"command_type":"test","source":"test","session_id":null,"attachment_id":null,"request_hash":42}}}"#,
            ]
            .join("\n"),
        )
        .expect("cache fixture should write");

    let cache = CommandResultCache::new_with_persistent_path(path.clone())
        .expect("malformed lines should not prevent cache load");

    assert_eq!(cache.completed_count().await, 1);
}

#[test]
fn a_typed_wifi_password_or_sim_pin_never_enters_the_persisted_fingerprint() {
    let hash = |command: serde_json::Value| {
        let request: LocalDaemonRequest =
            serde_json::from_value(serde_json::json!({"Device": {"command": command}})).unwrap();
        let fingerprint = CommandResultCache::fingerprint_for_test(&request);
        assert!(should_persist_completed_result(&fingerprint));
        CommandResultCache::request_hash_for_test(&fingerprint)
    };
    // A plaintext join must fail before any fingerprint or receipt can be made.
    for password in ["fake-password-1", "fake-password-2"] {
        let invalid = serde_json::json!({"Device": {"command": {
            "op": "wifi", "action": "connect", "ssid": "Home", "password": password
        }}});
        let err = serde_json::from_value::<LocalDaemonRequest>(invalid).unwrap_err();
        assert!(!err.to_string().contains(password));
    }
    let join = |ssid: &str, id: &str| {
        hash(serde_json::json!({"op":"wifi","action":"connect","ssid":ssid,"password_ref":id}))
    };
    let unlock =
        |pin: &str| hash(serde_json::json!({"op": "mobile", "action": "unlock_sim", "pin": pin}));

    assert_eq!(unlock("0000"), unlock("9999"));
    // The selected entry ID and SSID are public parts of the request identity.
    assert_ne!(join("Home", "entry-a"), join("Home", "entry-b"));
    assert_ne!(join("Home", "entry-a"), join("Cafe", "entry-a"));
    assert_ne!(join("Home", "entry-a"), unlock("0000"));
    // The at-most-once receipt of a gateway request binds the request the same way.
    let receipt = |pin: &str| {
        let request: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
            "Device": {"command": {"op": "mobile", "action": "unlock_sim", "pin": pin}}
        }))
        .unwrap();
        let command = KernelCommand::from_local_request("unlock-1", None, None, &request);
        CommandFingerprint::for_app_control(&command, &request)
    };
    assert_eq!(receipt("0000"), receipt("9999"));
}

#[test]
fn device_reads_are_answered_again_and_device_changes_keep_a_receipt() {
    let device = |command: serde_json::Value| -> LocalDaemonRequest {
        serde_json::from_value(serde_json::json!({"Device": {"command": command}})).unwrap()
    };
    for read in ["wifi", "bluetooth", "mobile", "sound", "display", "power"] {
        assert!(!request_is_cacheable(&device(
            serde_json::json!({"op": read, "action": "status"})
        )));
    }
    assert!(!request_is_cacheable(&device(
        serde_json::json!({"op": "areas"})
    )));
    assert!(request_is_cacheable(&device(
        serde_json::json!({"op": "wifi", "action": "forget", "ssid": "Home"})
    )));
    assert!(request_is_cacheable(&device(
        serde_json::json!({"op": "sound", "action": "set_muted", "target": "output", "muted": true})
    )));
    assert!(request_is_cacheable(&device(
        serde_json::json!({"op": "display", "action": "set_brightness", "percent": 40})
    )));
}

#[test]
fn contact_reads_are_answered_again_and_contact_changes_keep_a_receipt() {
    let contacts = |command: serde_json::Value| -> LocalDaemonRequest {
        serde_json::from_value(serde_json::json!({"PersonContacts": {"command": command}})).unwrap()
    };
    for read in [
        serde_json::json!({"action": "list", "query": "Ana"}),
        serde_json::json!({"action": "get", "id": "one"}),
        serde_json::json!({"action": "by_number", "number": "+34 612 345 678"}),
        serde_json::json!({"action": "export_vcard"}),
    ] {
        assert!(!request_is_cacheable(&contacts(read)));
    }
    for change in [
        serde_json::json!({"action": "delete", "id": "one"}),
        serde_json::json!({"action": "import_vcard", "path": "/home/person/contacts.vcf"}),
    ] {
        assert!(request_is_cacheable(&contacts(change)));
    }
}

#[test]
fn a_contact_never_enters_the_persisted_cache() {
    let fingerprint = |command: serde_json::Value| {
        let request: LocalDaemonRequest =
            serde_json::from_value(serde_json::json!({"PersonContacts": {"command": command}}))
                .unwrap();
        let fingerprint = CommandResultCache::fingerprint_for_test(&request);
        // The reply to a change holds the contact, so it is kept in memory only.
        assert!(!should_persist_completed_result(&fingerprint));
        CommandResultCache::request_hash_for_test(&fingerprint)
    };
    let details = |name: &str, number: &str| {
        serde_json::json!({
            "name": name, "phones": [{"number": number}], "favorite": false, "is_me": false,
        })
    };
    let create = |name: &str, number: &str| {
        fingerprint(serde_json::json!({"action": "create", "contact": details(name, number)}))
    };
    let update = |id: &str, name: &str, number: &str| {
        fingerprint(serde_json::json!({
            "action": "update", "id": id, "was": details(name, "+34 600 000 000"),
            "now": details(name, number),
        }))
    };
    let import =
        |text: &str| fingerprint(serde_json::json!({"action": "import_vcard", "vcard_text": text}));

    // No hash on disk tells one contact from another.
    assert_eq!(
        create("Ana García", "+34 612 345 678"),
        create("Ben Okafor", "+44 20 7946 0018")
    );
    assert_eq!(
        update("one", "Ana García", "+34 612 345 678"),
        update("one", "Ben Okafor", "+34 699 000 111")
    );
    assert_eq!(
        import("BEGIN:VCARD\r\nFN:Ana García\r\nEND:VCARD"),
        import("BEGIN:VCARD\r\nFN:Ben Okafor\r\nEND:VCARD")
    );
    // Nor does the receipt of a change, which is kept on disk.
    let receipt = |name: &str, number: &str| {
        let request: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
            "PersonContacts": {"command": {"action": "create", "contact": details(name, number)}}
        }))
        .unwrap();
        let command = KernelCommand::from_local_request("create-1", None, None, &request);
        CommandFingerprint::for_app_control(&command, &request)
    };
    assert_eq!(
        receipt("Ana García", "+34 612 345 678"),
        receipt("Ben Okafor", "+44 20 7946 0018")
    );
    // What is not the person's still tells two requests apart.
    assert_ne!(
        update("one", "Ana García", "+34 612 345 678"),
        update("two", "Ana García", "+34 612 345 678")
    );
    assert_ne!(
        create("Ana García", "+34 612 345 678"),
        update("one", "Ana García", "+34 612 345 678")
    );
    assert_ne!(
        fingerprint(serde_json::json!({"action": "delete", "id": "one"})),
        fingerprint(serde_json::json!({"action": "delete", "id": "two"}))
    );
}

#[test]
fn command_fingerprint_hash_is_stable() {
    let first = CommandResultCache::fingerprint_from_bytes_for_test(b"same request");
    let second = CommandResultCache::fingerprint_from_bytes_for_test(b"same request");
    let different = CommandResultCache::fingerprint_from_bytes_for_test(b"different request");

    assert_eq!(
        CommandResultCache::request_hash_for_test(&first),
        CommandResultCache::request_hash_for_test(&second)
    );
    assert_ne!(
        CommandResultCache::request_hash_for_test(&first),
        CommandResultCache::request_hash_for_test(&different)
    );
}

fn temp_cache_path(label: &str) -> PathBuf {
    let unique = crate::session::unix_epoch_ms();
    std::env::temp_dir().join(format!(
        "chariox-command-cache-{label}-{}-{unique}.jsonl",
        std::process::id()
    ))
}

fn persistent_result_for_test(
    command_id: &str,
    fingerprint: CommandFingerprint,
    completed_at_ms: u64,
    response: Option<Value>,
) -> PersistentCommandResult {
    PersistentCommandResult {
        command_id: command_id.to_string(),
        completed_at_ms,
        result: CachedCommandResult {
            response: serialized_response(&response),
            error: None,
            completed_at_ms,
            fingerprint,
        },
    }
}

#[tokio::test]
async fn at_most_once_receipts_never_evict_and_refuse_new_identity_at_capacity() {
    let path = temp_cache_path("at-most-once-capacity");
    let cache = CommandResultCache::new_with_persistent_path_and_retention(
        path.clone(),
        CommandResultRetentionPolicy {
            max_entries: 1,
            at_most_once: true,
            max_age_ms: Some(0),
            ..CommandResultRetentionPolicy::persistent()
        },
    )
    .unwrap();
    let fingerprint = CommandResultCache::fingerprint_from_bytes_for_test(b"input");
    let response = serde_json::json!({"accepted":true});
    assert!(matches!(
        cache
            .reserve_at_most_once("one", &fingerprint, response.clone())
            .await
            .unwrap(),
        CommandReservation::Dispatch
    ));
    cache
        .complete(
            "one".into(),
            fingerprint.clone(),
            &KernelOutgoingFrame::Response {
                kernel: None,
                request_id: "one".into(),
                response: Box::new(Some(response.clone())),
                error: None,
            },
        )
        .await;
    let capacity = match cache
        .reserve_at_most_once("two", &fingerprint, response.clone())
        .await
    {
        Err(error) => error,
        Ok(_) => panic!("full journal admitted a new receipt"),
    };
    assert!(is_receipt_capacity_error(&capacity));
    // The OS uses the same ErrorKind for ENOMEM. It is an I/O failure,
    // not receipt capacity, and cannot authorize the safety-control exception.
    let enomem = io::Error::from_raw_os_error(libc::ENOMEM);
    assert_eq!(enomem.kind(), capacity.kind());
    assert!(!is_receipt_capacity_error(&enomem));
    assert!(matches!(
        cache
            .reserve_at_most_once("one", &fingerprint, response.clone())
            .await
            .unwrap(),
        CommandReservation::Wait(_)
    ));
    let restored =
        CommandResultCache::new_with_persistent_path_and_retention(path.clone(), cache.retention)
            .unwrap();
    assert!(matches!(
        restored
            .reserve_at_most_once("one", &fingerprint, response)
            .await
            .unwrap(),
        CommandReservation::Wait(_)
    ));
    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn at_most_once_duplicates_wait_for_durable_settlement() {
    let path = temp_cache_path("at-most-once-blocked-settlement");
    let cache = std::sync::Arc::new(CommandResultCache::new_at_most_once(path.clone()).unwrap());
    let fingerprint = CommandResultCache::fingerprint_from_bytes_for_test(b"input");
    let unknown = serde_json::json!({"unknown":true});
    let success = serde_json::json!({"ok":true});
    assert!(matches!(
        cache
            .reserve_at_most_once("one", &fingerprint, unknown.clone())
            .await
            .unwrap(),
        CommandReservation::Dispatch
    ));
    let mut duplicate = match cache
        .reserve_at_most_once("one", &fingerprint, unknown.clone())
        .await
        .unwrap()
    {
        CommandReservation::Wait(wait) => wait,
        _ => panic!("duplicate must wait"),
    };
    let guard = cache.persistence.as_ref().unwrap().io_lock.lock().await;
    let task_cache = cache.clone();
    let task_fingerprint = fingerprint.clone();
    let task_success = success.clone();
    let mut completion = tokio::spawn(async move {
        task_cache
            .complete_at_most_once("one".into(), task_fingerprint, task_success, unknown)
            .await
    });
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), &mut completion)
            .await
            .is_err()
    );
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), &mut duplicate)
            .await
            .is_err()
    );
    drop(guard);
    completion.await.unwrap().unwrap();
    assert_eq!(
        *duplicate.await.unwrap().response_value(),
        Some(success.clone())
    );
    let restored = CommandResultCache::new_at_most_once(path.clone()).unwrap();
    let replay = match restored
        .reserve_at_most_once("one", &fingerprint, serde_json::Value::Null)
        .await
        .unwrap()
    {
        CommandReservation::Wait(wait) => wait,
        _ => panic!("settled receipt must replay"),
    };
    assert_eq!(*replay.await.unwrap().response_value(), Some(success));
    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn at_most_once_sync_failure_reports_unknown_to_every_caller() {
    let path = temp_cache_path("at-most-once-failed-sync");
    let cache = CommandResultCache::new_at_most_once(path.clone()).unwrap();
    let fingerprint = CommandResultCache::fingerprint_from_bytes_for_test(b"input");
    let unknown = serde_json::json!({"unknown":true});
    assert!(matches!(
        cache
            .reserve_at_most_once("one", &fingerprint, unknown.clone())
            .await
            .unwrap(),
        CommandReservation::Dispatch
    ));
    let duplicate = match cache
        .reserve_at_most_once("one", &fingerprint, unknown.clone())
        .await
        .unwrap()
    {
        CommandReservation::Wait(wait) => wait,
        _ => panic!("duplicate must wait"),
    };
    cache.fail_settlement_sync.store(true, Ordering::SeqCst);
    assert!(cache
        .complete_at_most_once(
            "one".into(),
            fingerprint.clone(),
            serde_json::json!({"ok":true}),
            unknown.clone()
        )
        .await
        .is_err());
    assert_eq!(
        *duplicate.await.unwrap().response_value(),
        Some(unknown.clone())
    );
    let replay = match cache
        .reserve_at_most_once("one", &fingerprint, unknown.clone())
        .await
        .unwrap()
    {
        CommandReservation::Wait(wait) => wait,
        _ => panic!("failed settlement must never redispatch"),
    };
    assert_eq!(*replay.await.unwrap().response_value(), Some(unknown));
    let _ = fs::remove_file(path);
}

#[test]
fn saved_snapshot_restore_is_not_transport_cacheable() {
    let request =
        LocalDaemonRequest::RestoreAppDataSnapshot(crate::local::RestoreAppDataSnapshotRequest {
            installation_id: "installed".into(),
            expected_generation: "1".into(),
            snapshot_id: "snapshot-saved".into(),
        });
    assert!(!request_is_cacheable(&request));
}

#[test]
fn command_cache_replays_generated_responses_beyond_input_nesting_limit() {
    let mut response = Value::Null;
    for _ in 0..150 {
        response = Value::Array(vec![response]);
    }
    let result = persistent_result_for_test(
        "nested",
        CommandResultCache::fingerprint_from_bytes_for_test(b"nested"),
        1,
        Some(response.clone()),
    )
    .result;
    assert_eq!(*result.response_value(), Some(response));
}

#[test]
fn command_cache_replays_floats_without_precision_loss() {
    for value in [
        -0.0_f64,
        51.248178375505404,
        2.0030397744267762e-253,
        3.9287532173373315e299,
    ] {
        let result = persistent_result_for_test(
            "float",
            CommandResultCache::fingerprint_from_bytes_for_test(b"float"),
            1,
            Some(serde_json::json!({ "value": value })),
        )
        .result;
        let replayed = (*result.response_value()).unwrap();
        assert_eq!(
            replayed["value"].as_f64().unwrap().to_bits(),
            value.to_bits()
        );
    }
}

#[test]
fn md_capture_observations_reenter_live_protection_instead_of_replaying_pixels() {
    let request: crate::local::LocalDaemonRequest = serde_json::from_value(serde_json::json!({
        "CaptureVisibleRegion": {
            "capture_id": "capture-1",
            "surface": {"kind":"kernel_browser","tab_id":"host-tab-1","generation":1},
            "region": {"x":0,"y":0,"width":1,"height":1,"viewport_width":1280,"viewport_height":800,"frame_width":1280,"frame_height":800}
        }
    })).unwrap();
    assert!(!super::request_is_cacheable(&request));
}

#[test]
fn mp08_room_display_resume_and_open_recheck_live_authority_instead_of_cached_grants() {
    for value in [
        serde_json::json!({"GetSliceDisplayEndpoint":{"slice_ref":"slice-1","session_id":"room-1","attachment_id":"attachment-1","viewer_public_key":"key","shared_display":{"codecs":["avc1.420033"],"bitrate":8000000,"device_scale_factor":2}}}),
        serde_json::json!({"KernelBrowser":{"command":{"op":"display_suspend","subscription_id":"room-display-one","generation":1}}}),
        serde_json::json!({"KernelBrowser":{"command":{"op":"display_resume","subscription_id":"room-display-one","generation":1}}}),
    ] {
        let request: LocalDaemonRequest = serde_json::from_value(value).unwrap();
        assert!(!request_is_cacheable(&request));
    }
}

#[test]
fn room_exec_stream_bytes_never_enter_transport_result_caches() {
    use crate::local::{RunCommandOperation as Op, RunCommandRequest};
    for operation in [
        Op::ExecList,
        Op::ExecWrite {
            exec_id: "exec-1".into(),
            offset: 0,
            data_base64: "AP8=".into(),
        },
        Op::ExecRead {
            exec_id: "exec-1".into(),
            after_cursor: 0,
            wait_ms: 0,
        },
        Op::ExecStdinClose {
            exec_id: "exec-1".into(),
            offset: 2,
        },
        Op::ExecCancel {
            exec_id: "exec-1".into(),
        },
        Op::ExecClose {
            exec_id: "exec-1".into(),
        },
    ] {
        let request = LocalDaemonRequest::RunCommand(RunCommandRequest {
            target: crate::local::CommandTarget::RoomWorkspace {
                session_id: "room-1".into(),
            },
            acting_agent: None,
            operation,
        });
        assert!(!request_is_cacheable(&request));
    }
    let open = LocalDaemonRequest::RunCommand(RunCommandRequest {
        target: crate::local::CommandTarget::RoomWorkspace {
            session_id: "room-1".into(),
        },
        acting_agent: None,
        operation: Op::ExecOpen {
            command: vec!["cat".into()],
            directory: None,
            timeout_ms: None,
            deadline_unix_ms: None,
            stdin_file: None,
        },
    });
    assert!(
        request_is_cacheable(&open),
        "a command start still has an at-most-once receipt"
    );
}

// MP-08 / MP-09 / MP-10 / MP-11: polled reads are answered again on replay, so their
// responses (a whole session list each) never fill the result cache.
#[test]
fn reads_are_not_kept_for_replay() {
    for read in [
        serde_json::json!({"ListSessions":null}),
        serde_json::json!({"GetSessionState":{"session_id":"s"}}),
        serde_json::json!({"GetDaemonHealth":null}),
        serde_json::json!({"ReadKernelFile":{"path":"/tmp/file","offset":0,"length":1}}),
    ] {
        let request: LocalDaemonRequest = serde_json::from_value(read).unwrap();
        assert!(!request_is_cacheable(&request), "{request:?}");
    }
    let submit: LocalDaemonRequest = serde_json::from_value(serde_json::json!({"SubmitPrompt":{
        "session_id":"s","attachment_id":"a","target_agent_id":null,"prompt":"p","attachments":[]}}))
    .unwrap();
    assert!(request_is_cacheable(&submit));
}

// MP-08 / MP-09 / MP-10 / MP-11 (relayflood): a command that timed out on the caller was
// retried three times in four seconds and each retry received the same 379 KB result.
#[tokio::test(start_paused = true)]
async fn a_retried_command_id_is_answered_in_full_once_per_ten_seconds() {
    let cache = CommandResultCache::default();
    assert!(cache.may_answer_retry("l2-exec-1"));
    assert!(!cache.may_answer_retry("l2-exec-1"));
    tokio::time::sleep(std::time::Duration::from_secs(4)).await;
    assert!(!cache.may_answer_retry("l2-exec-1"));
    assert!(
        cache.may_answer_retry("l2-exec-2"),
        "another command id is not held back"
    );
    tokio::time::sleep(std::time::Duration::from_secs(7)).await;
    assert!(cache.may_answer_retry("l2-exec-1"));
}

#[test]
fn location_current_is_cached_in_memory_only_and_never_persisted() {
    let device = |command: serde_json::Value| -> LocalDaemonRequest {
        serde_json::from_value(serde_json::json!({"Device": {"command": command}})).unwrap()
    };
    for read in [
        serde_json::json!({"op": "location", "action": "status"}),
        serde_json::json!({"op": "location", "action": "summary"}),
        serde_json::json!({"op": "location", "action": "track", "offset": 0}),
    ] {
        assert!(!request_is_cacheable(&device(read)));
    }
    for non_read in [
        serde_json::json!({"op": "location", "action": "current"}),
        serde_json::json!({"op": "location", "action": "set_enabled", "enabled": true}),
        serde_json::json!({"op": "location", "action": "set_agents", "allowed": true}),
        serde_json::json!({"op": "location", "action": "start", "interval_s": 5}),
        serde_json::json!({"op": "location", "action": "stop"}),
    ] {
        let request = device(non_read);
        assert!(request_is_cacheable(&request));
        let fingerprint = CommandResultCache::fingerprint_for_test(&request);
        assert_eq!(fingerprint.command_type, "device.location");
        assert!(!should_persist_completed_result(&fingerprint));
    }
}

#[tokio::test]
async fn row_1575_answers_with_a_relay_token_or_the_account_never_reach_the_disk() {
    let path = temp_cache_path("row-1575-cloud-answers");
    let cache = CommandResultCache::new_with_persistent_path(path.clone()).unwrap();
    let answer = |id: &str| KernelOutgoingFrame::Response {
        kernel: None,
        request_id: id.into(),
        response: Box::new(Some(serde_json::json!({"held": "synthetic-relay-token"}))),
        error: None,
    };
    for (id, command_type, request) in [
        (
            "poll",
            "cloud_relay.login.poll",
            serde_json::json!({"PollCloudRelayLogin": {"api_url": "https://cloud.example.test", "device_code": "synthetic-device"}}),
        ),
        (
            "connect",
            "cloud_relay.connect",
            serde_json::json!({"ConnectCloudRelay": null}),
        ),
        (
            "client-token",
            "cloud_relay.client_token.issue",
            serde_json::json!({"IssueCloudRelayClientToken": {"target_daemon_alias": "home", "client_id": "client-1"}}),
        ),
        (
            "connection",
            "kernel.client_connection.resolve",
            serde_json::json!({"ResolveKernelClientConnection": {"kernel_ref": "home"}}),
        ),
        (
            "issuer-token",
            "relay_issuer.client_token.issue",
            serde_json::json!({"IssueRelayClientToken": {"client_id": "client-1", "public_key_thumbprint": "e".repeat(64), "scope": "metadata"}}),
        ),
        (
            "joined-link",
            "terminal_pairing_link.join",
            serde_json::json!({"JoinTerminalPairingLink": {"pairing_link": "synthetic-link", "terminal_id": "terminal-1", "public_key_thumbprint": "e".repeat(64)}}),
        ),
    ] {
        let request: LocalDaemonRequest = serde_json::from_value(request).unwrap();
        assert!(
            request_is_cacheable(&request),
            "{id} keeps its retry answer"
        );
        let fingerprint = CommandResultCache::fingerprint_for_test(&request);
        assert_eq!(fingerprint.command_type, command_type);
        assert!(matches!(
            cache.reserve(id, &fingerprint).await,
            CommandReservation::Dispatch
        ));
        cache
            .complete(id.into(), fingerprint.clone(), &answer(id))
            .await;
        assert!(matches!(
            cache.reserve(id, &fingerprint).await,
            CommandReservation::Wait(_)
        ));
        assert!(!fs::read_to_string(&path)
            .unwrap_or_default()
            .contains("synthetic-relay-token"));
    }

    // A file written before this rule loses the answer when the kernel starts.
    let other = CommandResultCache::fingerprint_for_test(&LocalDaemonRequest::ListSessions(
        ListSessionsRequest,
    ));
    assert!(matches!(
        cache.reserve("older", &other).await,
        CommandReservation::Dispatch
    ));
    cache
        .complete("older".into(), other.clone(), &answer("older"))
        .await;
    let written = fs::read_to_string(&path).unwrap();
    assert!(written.contains("synthetic-relay-token"));
    drop(cache);
    let older = written.replace(&other.command_type, "cloud_relay.client_token.issue");
    assert_ne!(older, written);
    fs::write(&path, older).unwrap();
    CommandResultCache::new_with_persistent_path(path.clone()).unwrap();
    assert!(!fs::read_to_string(&path)
        .unwrap()
        .contains("synthetic-relay-token"));
    let _ = fs::remove_file(path);
}

/// A call as a client or an agent got it from v0.1.0, with everything that was said and agreed on it.
fn call_answer_with_words() -> Value {
    serde_json::json!({"Call": {"result": {
        "event": "call", "next_seq": 2,
        "lines": [{"seq": 1, "at_ms": 1, "speaker": "caller", "text": "WORDS of the caller", "final": true}],
        "call": {
            "call_id": "call-1936", "direction": "incoming", "number": "+15550100142", "contact_name": "Mia Berg",
            "state": {"phase": "ended", "reason": "remote_ended"},
            "handler": {"kind": "agent", "session_id": "s", "agent_id": "a", "instruction": "WORDS in the handler"},
            "audio": {"muted": false, "speaker": false},
            "started_at_ms": 1, "answered_at_ms": 2, "ended_at_ms": 3,
            "audit": {
                "instruction": "WORDS of the instruction", "voice_mode": "cascade", "voice_services": [],
                "disclosure_played": true, "tools_used": [], "summary": "WORDS of the summary", "audio_kept": false,
                "guidance": ["WORDS of the guidance"]
            }
        }
    }}})
}

/// Row 1936: the receipt files keep no word of a call. What v0.1.0 left in them is gone after the next start, the
/// identity of the request stays, and new receipts are written without the words.
#[tokio::test]
async fn row_1936_receipts_on_disk_hold_no_word_of_a_call_and_old_ones_lose_theirs() {
    let request: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
        "Call": {"command": {"op": "read", "call_id": "call-1936"}}
    }))
    .unwrap();
    let hangup: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
        "Call": {"command": {"op": "hangup", "call_id": "call-1936"}}
    }))
    .unwrap();
    let answer = call_answer_with_words();
    let parsed: crate::local::LocalDaemonResponse = serde_json::from_value(answer.clone())
        .expect("the fixture is a call answer of this protocol");
    assert_eq!(serde_json::to_value(parsed).unwrap(), answer);
    // The answer to an agent that asked for a call: it holds what the call agent was asked to say.
    let requested = serde_json::json!({"Call": {"result": {
        "event": "call_requested", "request_id": "call-1936", "call": answer["Call"]["result"]["call"].clone(),
    }}});
    let mut unreadable = answer.clone();
    unreadable["Call"]["result"]["of_another_version"] = true.into();

    for gateway in [false, true] {
        let stored = |answer: &Value| match gateway {
            true => serde_json::json!({"ok": answer}),
            false => answer.clone(),
        };
        let open = |path: &PathBuf| {
            let opened = if gateway {
                CommandResultCache::new_at_most_once_expiring(path, 900_000, 64)
            } else {
                CommandResultCache::new_with_persistent_path(path)
            };
            opened.unwrap()
        };
        let path = temp_cache_path(if gateway {
            "calls-gateway"
        } else {
            "calls-client"
        });
        let now = crate::session::unix_epoch_ms();
        let left = [
            ("read-1", &answer),
            ("read-2", &unreadable),
            ("asked-for", &requested),
        ]
        .map(|(id, answer)| {
            let entry = persistent_result_for_test(
                id,
                CommandResultCache::fingerprint_for_test(&request),
                now,
                Some(stored(answer)),
            );
            serde_json::to_string(&entry).unwrap() + "\n"
        });
        fs::write(&path, left.concat()).unwrap();
        assert!(fs::read_to_string(&path).unwrap().contains("WORDS"));

        let cache = open(&path);
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("WORDS"), "gateway {gateway}: {text}");
        for id in ["read-1", "read-2", "asked-for"] {
            assert!(text.contains(id), "{id}: {text}");
        }
        assert!(text.contains("Mia Berg"), "{text}");
        for id in ["read-1", "read-2", "asked-for"] {
            let results = cache.results.lock().await;
            let Some(CommandResultEntry::Completed(kept)) = results.get(id) else {
                panic!("the receipt of {id} stays");
            };
            let kept = kept.response_value().unwrap().to_string();
            assert!(!kept.contains("WORDS"), "{kept}");
        }

        let fingerprint = CommandResultCache::fingerprint_for_test(&hangup);
        if gateway {
            let unknown = serde_json::json!({"interrupted": true});
            let reserved = cache
                .reserve_at_most_once("hangup-1", &fingerprint, unknown.clone())
                .await
                .unwrap();
            assert!(matches!(reserved, CommandReservation::Dispatch));
            cache
                .complete_at_most_once("hangup-1".into(), fingerprint, stored(&answer), unknown)
                .await
                .unwrap();
        } else {
            let complete = |id: &'static str, answer: &Value| {
                let frame = KernelOutgoingFrame::Response {
                    kernel: None,
                    request_id: id.into(),
                    response: Box::new(Some(answer.clone())),
                    error: None,
                };
                let (cache, fingerprint) = (&cache, fingerprint.clone());
                async move { cache.complete(id.into(), fingerprint, &frame).await }
            };
            complete("hangup-1", &answer).await;
            complete("request-1", &requested).await;
            assert!(!fs::read_to_string(&path).unwrap().contains("WORDS"));
            // The file is also written anew from memory, which keeps the full answers for a repeated request.
            let in_memory = cache.completed_results_snapshot().await;
            assert!(serde_json::to_string(&in_memory).unwrap().contains("WORDS"));
            let skipped = &cache.persistence.as_ref().unwrap().skipped_compactions;
            skipped.store(COMMAND_RESULT_COMPACTION_SKIP_LIMIT, Ordering::Release);
            complete("hangup-2", &answer).await;
            assert_eq!(
                skipped.load(Ordering::Acquire),
                0,
                "the file was written anew"
            );
            let text = fs::read_to_string(&path).unwrap();
            assert!(
                text.contains("request-1") && text.contains("hangup-2"),
                "{text}"
            );
        }
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("hangup-1"), "{text}");
        assert!(!text.contains("WORDS"), "gateway {gateway}: {text}");
        drop(cache);
        fs::remove_file(&path).unwrap();
    }
}

/// Row 1968: the receipt files keep no word of a text message, also not of one that only stands in a notice of the
/// Inbox. A kernel before this one left them there; they are gone after the next start.
#[tokio::test]
async fn row_1968_receipts_on_disk_hold_no_word_of_a_message_and_old_ones_lose_theirs() {
    let request = |value: Value| serde_json::from_value::<LocalDaemonRequest>(value).unwrap();
    let dismiss = request(serde_json::json!({"SetInboxCardState": {
        "card_ids": ["card-1"], "change": {"dismiss": {}}
    }}));
    let mute = request(serde_json::json!({"SetInboxMute": {
        "origin": {"session_id": "s", "agent_id": "a"}, "muted": true
    }}));
    let send = request(serde_json::json!({"Messages": {"command": {
        "op": "send", "to": "+15550100142", "body": "WORDS to send"
    }}}));
    let inbox = serde_json::json!({"PersonInbox": {
        "cards": [{"card_id": "card-2", "body": "WORDS of another message"}], "mutes": []
    }});
    let sent = serde_json::json!({"Messages": {"result": {
        "event": "sent", "message": {"body": "WORDS to send"}
    }}});
    let asked = [
        ("dismiss", &dismiss, &inbox),
        ("mute", &mute, &inbox),
        ("send", &send, &sent),
    ];
    let now = crate::session::unix_epoch_ms();
    for gateway in [false, true] {
        let stored = |answer: &Value| match gateway {
            true => serde_json::json!({"ok": answer}),
            false => answer.clone(),
        };
        let path = temp_cache_path(if gateway {
            "messages-gateway"
        } else {
            "messages-client"
        });
        let left = asked.map(|(id, request, answer)| {
            let entry = persistent_result_for_test(
                id,
                CommandResultCache::fingerprint_for_test(request),
                now,
                Some(stored(answer)),
            );
            serde_json::to_string(&entry).unwrap() + "\n"
        });
        fs::write(&path, left.concat()).unwrap();
        let cache = if gateway {
            CommandResultCache::new_at_most_once_expiring(&path, 900_000, 64)
        } else {
            CommandResultCache::new_with_persistent_path(&path)
        }
        .unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("WORDS"), "gateway {gateway}: {text}");
        // The gateway never runs a request twice, so its receipt stays; a client's request may run again.
        for (id, ..) in asked {
            assert_eq!(text.contains(id), gateway, "{id}: {text}");
        }

        for (id, request, answer) in asked {
            let id = format!("new-{id}");
            let fingerprint = CommandResultCache::fingerprint_for_test(request);
            if gateway {
                let unknown = serde_json::json!({"interrupted": true});
                let reserved = cache
                    .reserve_at_most_once(&id, &fingerprint, unknown.clone())
                    .await
                    .unwrap();
                assert!(matches!(reserved, CommandReservation::Dispatch));
                cache
                    .complete_at_most_once(id, fingerprint, stored(answer), unknown)
                    .await
                    .unwrap();
            } else {
                let frame = KernelOutgoingFrame::Response {
                    kernel: None,
                    request_id: id.clone(),
                    response: Box::new(Some(answer.clone())),
                    error: None,
                };
                cache.complete(id, fingerprint, &frame).await;
            }
        }
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("WORDS"), "gateway {gateway}: {text}");
        assert_eq!(text.contains("new-send"), gateway, "{text}");
        drop(cache);
        fs::remove_file(&path).unwrap();
    }
}

#[test]
fn a_waiting_code_and_the_signed_in_devices_are_never_persisted() {
    for command in [
        serde_json::json!({"op": "sign_ins", "action": "approve", "code": "KTRW-4H7M", "pin": "2580"}),
        serde_json::json!({"op": "sign_ins", "action": "sign_out", "id": "s1"}),
    ] {
        let request: LocalDaemonRequest =
            serde_json::from_value(serde_json::json!({"Device": {"command": command}})).unwrap();
        let fingerprint = CommandResultCache::fingerprint_for_test(&request);
        assert!(!should_persist_completed_result(&fingerprint));
    }
}

fn damaged_siblings(dir: &std::path::Path, file_name: &str) -> Vec<PathBuf> {
    let prefix = format!("{file_name}.damaged-");
    fs::read_dir(dir)
        .expect("read cache dir")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(&prefix))
        })
        .collect()
}

#[tokio::test]
async fn row2912_damaged_command_cache_starts_keeps_old_file_and_salvages_valid_entries() {
    let dir = crate::test_support::TestTempDir::new("row2912-salvage");
    let path = dir.path().join("command-results.jsonl");
    let now = crate::session::unix_epoch_ms();
    let fp_before = CommandResultCache::fingerprint_from_bytes_for_test(b"before");
    let fp_after = CommandResultCache::fingerprint_from_bytes_for_test(b"after");
    let entry_before = persistent_result_for_test(
        "local:cmd-good-before",
        fp_before.clone(),
        now,
        Some(serde_json::json!({"ok": "before"})),
    );
    let entry_after = persistent_result_for_test(
        "local:cmd-good-after",
        fp_after.clone(),
        now,
        Some(serde_json::json!({"ok": "after"})),
    );

    let mut raw = Vec::new();
    raw.extend_from_slice(serde_json::to_string(&entry_before).unwrap().as_bytes());
    raw.push(b'\n');
    raw.extend_from_slice(b"{\"command_id\":\"local:cmd-utf8\",\"completed_at_ms\":1,\"result\":");
    raw.extend_from_slice(&[0xff, 0xfe]);
    raw.extend_from_slice(b"}\n");
    raw.extend_from_slice(serde_json::to_string(&entry_after).unwrap().as_bytes());
    raw.push(b'\n');
    fs::write(&path, &raw).expect("seed damaged command cache");

    let cache = CommandResultCache::new_with_persistent_path(&path)
        .expect("damaged ordinary command cache must not block kernel startup");

    let backups = damaged_siblings(dir.path(), "command-results.jsonl");
    assert_eq!(
        backups.len(),
        1,
        "original damaged file must be kept beside"
    );
    assert_eq!(
        fs::read(&backups[0]).expect("read preserved damaged cache"),
        raw
    );

    let CommandReservation::Wait(rx_before) =
        cache.reserve("local:cmd-good-before", &fp_before).await
    else {
        panic!("salvaged valid entry before damage must replay, not dispatch again");
    };
    assert_eq!(
        *rx_before.await.unwrap().response_value(),
        Some(serde_json::json!({"ok": "before"}))
    );

    let CommandReservation::Wait(rx_after) = cache.reserve("local:cmd-good-after", &fp_after).await
    else {
        panic!("salvaged valid entry after damage must replay, not dispatch again");
    };
    assert_eq!(
        *rx_after.await.unwrap().response_value(),
        Some(serde_json::json!({"ok": "after"}))
    );
}

#[tokio::test]
async fn row2912_earlier_command_with_lost_result_never_runs_twice_across_restarts() {
    let dir = crate::test_support::TestTempDir::new("row2912-no-rerun");
    let path = dir.path().join("command-results.jsonl");
    let mut raw = Vec::new();
    raw.extend_from_slice(
        b"{\"command_id\":\"local:cmd-lost-json\",\"completed_at_ms\":1,\"result\":{\"incomplete\n",
    );
    raw.extend_from_slice(
        b"{\"command_id\":\"local:cmd-lost-utf8\",\"completed_at_ms\":1,\"result\":",
    );
    raw.extend_from_slice(&[0xff, 0xfe]);
    raw.extend_from_slice(b"}\n");
    fs::write(&path, &raw).expect("seed damaged command cache");

    let fp = CommandResultCache::fingerprint_from_bytes_for_test(b"replay");
    for round in 0..2 {
        let cache = CommandResultCache::new_with_persistent_path(&path)
            .expect("damaged cache must open cleanly");
        for lost_id in ["local:cmd-lost-json", "local:cmd-lost-utf8"] {
            let CommandReservation::Wait(rx) = cache.reserve(lost_id, &fp).await else {
                panic!("round {round}: lost command {lost_id} must never dispatch a second time");
            };
            let cached = rx.await.expect("lost result error frame");
            assert_eq!(*cached.response_value(), None);
            let error = cached
                .error
                .expect("lost command must answer with an error");
            assert_eq!(error.code, "command_result_lost");
            assert!(!error.retryable);
        }
        if round == 0 {
            let fresh_fp = CommandResultCache::fingerprint_from_bytes_for_test(b"fresh");
            assert!(matches!(
                cache.reserve("local:cmd-fresh", &fresh_fp).await,
                CommandReservation::Dispatch
            ));
        }
    }

    let backups = damaged_siblings(dir.path(), "command-results.jsonl");
    assert_eq!(backups.len(), 1, "original damaged file must stay beside");
    assert_eq!(fs::read(&backups[0]).expect("read preserved backup"), raw);
}

#[tokio::test]
async fn row2912_unreadable_cache_path_is_kept_beside_while_at_most_once_stays_fail_closed() {
    let dir = crate::test_support::TestTempDir::new("row2912-unreadable");
    let path = dir.path().join("command-results.jsonl");
    fs::create_dir(&path).expect("seed directory in place of cache file");
    fs::write(path.join("sentinel.txt"), b"keep-me").expect("seed marker inside dir");

    let _cache = CommandResultCache::new_with_persistent_path(&path)
        .expect("unreadable ordinary command cache path must not block startup");
    let backups = damaged_siblings(dir.path(), "command-results.jsonl");
    assert_eq!(backups.len(), 1, "old unreadable entry must be kept beside");
    assert_eq!(
        fs::read(backups[0].join("sentinel.txt")).expect("preserved marker"),
        b"keep-me"
    );

    let amo_path = dir.path().join("at-most-once.jsonl");
    fs::write(&amo_path, b"not-json\n").expect("seed corrupt at-most-once file");
    assert!(
        CommandResultCache::new_at_most_once(&amo_path).is_err(),
        "separate at-most-once receipt fences must stay fail-closed"
    );
}

#[tokio::test]
async fn row2841_concurrent_persist_completed_best_effort_writes_both_receipts_on_healthy_disk() {
    let dir = crate::test_support::TestTempDir::new("row2841-concurrent-persist");
    let path = dir.path().join("command-results.jsonl");
    let cache = std::sync::Arc::new(
        CommandResultCache::new_with_persistent_path(&path).expect("open cache"),
    );

    let fp1 = CommandResultCache::fingerprint_from_bytes_for_test(b"cmd-1");
    let fp2 = CommandResultCache::fingerprint_from_bytes_for_test(b"cmd-2");
    assert!(matches!(
        cache.reserve("local:row2841-concurrent-1", &fp1).await,
        CommandReservation::Dispatch
    ));
    assert!(matches!(
        cache.reserve("local:row2841-concurrent-2", &fp2).await,
        CommandReservation::Dispatch
    ));

    let frame1 = KernelOutgoingFrame::Response {
        kernel: None,
        request_id: "row2841-concurrent-1".to_string(),
        response: Box::new(Some(serde_json::json!({"ok": 1}))),
        error: None,
    };
    let frame2 = KernelOutgoingFrame::Response {
        kernel: None,
        request_id: "row2841-concurrent-2".to_string(),
        response: Box::new(Some(serde_json::json!({"ok": 2}))),
        error: None,
    };

    let (id1, cached1) = cache
        .complete_in_memory(
            "local:row2841-concurrent-1".to_string(),
            fp1.clone(),
            &frame1,
        )
        .await
        .expect("persistable entry 1");
    let (id2, cached2) = cache
        .complete_in_memory(
            "local:row2841-concurrent-2".to_string(),
            fp2.clone(),
            &frame2,
        )
        .await
        .expect("persistable entry 2");

    // Hold io_lock briefly to simulate an active disk write from another command on a healthy
    // disk, then release it; both concurrent persist calls must serialize and write durably.
    let io_guard = cache
        .persistence
        .as_ref()
        .expect("persistent cache")
        .io_lock
        .lock()
        .await;
    let c1 = std::sync::Arc::clone(&cache);
    let c2 = std::sync::Arc::clone(&cache);
    let t1 = tokio::spawn(async move { c1.persist_completed_best_effort(id1, cached1).await });
    let t2 = tokio::spawn(async move { c2.persist_completed_best_effort(id2, cached2).await });
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    drop(io_guard);
    t1.await.expect("persist 1");
    t2.await.expect("persist 2");

    let reopened = CommandResultCache::new_with_persistent_path(&path).expect("reopen cache");
    for (id, fp, expected) in [
        ("local:row2841-concurrent-1", fp1, 1),
        ("local:row2841-concurrent-2", fp2, 2),
    ] {
        let CommandReservation::Wait(rx) = reopened.reserve(id, &fp).await else {
            panic!("durable receipt {id} was silently dropped during concurrent persistence");
        };
        let restored = rx.await.expect("restored receipt");
        assert_eq!(
            *restored.response_value(),
            Some(serde_json::json!({"ok": expected}))
        );
    }
}
