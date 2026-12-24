use super::*;
use chariox_app_package::VerifiedApp as _;
use crate::durable_state::DurableKernelStateStore;
use chariox_app_runtime::release_store::ReleaseStore;
use chariox_app_package::VerificationPolicy;
use chariox_app_package::verify_app as verify;
use crate::durable_state::app_installation_staging::AppVerifiedInstallationMutation;
use crate::durable_state::app_publishers::AppPublisherMutation;
use crate::durable_state::apps::{AppRegistryMutation, AppRegistryOutcome};
use chariox_app_runtime::installation::{
    CapabilityApproval, CapabilityDecision, VerifiedInstallCandidate,
};
use chariox_app_runtime::publisher_trust::TrustDecision;
use chariox_app_runtime::release_store::StageBudget;

#[test]
fn active_release_metadata_cache_verifies_once_and_invalidates_on_upgrade_trust_and_uninstall()
{
    let scratch = crate::test_temp_dir::TestTempDir::new("active-release-cache");
    let store =
        DurableKernelStateStore::open_owned(scratch.path().join("kernel.sqlite")).unwrap();
    crate::durable_state::app_state::fixture_staged_inbox_installation(&store, "alice");

    assert_eq!(store.active_release_verify_count(), 0);
    for _ in 0..5 {
        let event_catalog = store
            .active_app_event_catalog("alice", "installed")
            .unwrap();
        assert!(event_catalog.outgoing_events().next().is_some());
        let (generation, incoming) = store
            .active_app_incoming_catalog("alice", "installed")
            .unwrap();
        assert_eq!(generation, 1);
        assert!(incoming.version("received").is_some());
        let outgoing = store
            .active_app_outgoing_events("alice", "installed")
            .unwrap();
        assert!(!outgoing.is_empty());
        let (digest, caps_json) = store.active_app_capabilities("alice", "installed").unwrap();
        assert!(digest.starts_with("sha256:"));
        assert!(caps_json.is_object());
        let _ = store
            .active_app_connection_capabilities("alice", "installed")
            .unwrap();
        let installation = store.get_app_installation("alice", "installed").unwrap();
        let projected = crate::runtime::app_control::projection::installation_with_events(
            &store,
            "alice",
            installation,
        );
        assert!(!projected.events.is_empty());
    }
    assert_eq!(
        store.active_release_verify_count(),
        1,
        "repeated active-release metadata reads must verify the .cxapp archive only once"
    );
    assert_eq!(store.active_release_cache.cached_entry_count(), 1);

    // Upgrade installation to generation 2 with a distinct package digest:
    // cache must evict the old generation and verify the new release once.
    let (v2_bytes, publisher) =
        crate::durable_state::app_state::fixture_release_package("2.0.0", 2, true);
    let verified_v2 = verify(
        &v2_bytes,
        &VerificationPolicy::new(
            crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
            vec![publisher.clone()],
        ),
    )
    .unwrap();
    ReleaseStore::open_or_create(store.path())
        .unwrap()
        .stage(
            &verified_v2,
            &v2_bytes,
            StageBudget {
                max_stage_bytes: 2 * 1024 * 1024,
                reserved_bytes: 2 * 1024 * 1024,
                host_reserve_bytes: 2 * 1024 * 1024,
            },
        )
        .unwrap();
    let trust = store
        .trusted_app_publisher("alice", &publisher.publisher_id, &publisher.key_id)
        .unwrap();
    let candidate = VerifiedInstallCandidate::from_verified(&verified_v2, &trust).unwrap();
    let AppRegistryOutcome::Update(staged) = store
        .mutate_verified_app_installation(
            "alice",
            AppVerifiedInstallationMutation::Stage {
                installation_id: "installed".into(),
                expected_generation: 1,
                candidate,
                now_ms: 10,
            },
        )
        .unwrap()
    else {
        panic!("expected staged update");
    };
    store
        .mutate_app_installation(
            "alice",
            AppRegistryMutation::Decide {
                token: staged.token.clone(),
                decision: CapabilityDecision::Approved {
                    approval: CapabilityApproval {
                        decision_id: "approve-v2".into(),
                        authority_ref: "kernel-test".into(),
                    },
                },
                now_ms: 11,
            },
        )
        .unwrap();
    store
        .mutate_app_installation(
            "alice",
            AppRegistryMutation::Quiesce {
                token: staged.token.clone(),
                now_ms: 12,
            },
        )
        .unwrap();
    store
        .mutate_app_installation(
            "alice",
            AppRegistryMutation::MarkPrepared {
                token: staged.token.clone(),
                now_ms: 13,
            },
        )
        .unwrap();
    store
        .mutate_verified_app_installation(
            "alice",
            AppVerifiedInstallationMutation::Commit {
                token: staged.token,
                now_ms: 14,
            },
        )
        .unwrap();

    let (v2_digest, _) = store.active_app_capabilities("alice", "installed").unwrap();
    assert_eq!(v2_digest, verified_v2.package_digest());
    let _ = store
        .active_app_event_catalog("alice", "installed")
        .unwrap();
    assert_eq!(store.active_release_verify_count(), 2);
    assert_eq!(
        store.active_release_cache.cached_entry_count(),
        1,
        "upgraded generation must replace the previous cache entry"
    );

    // Install a second installation so we test uninstall eviction independently of revocation.
    crate::durable_state::app_state::fixture_installation(&store, "alice", "installed-2");
    let (v1_bytes, v1_publisher) = crate::durable_state::app_state::fixture_event_package();
    let verified_v1 = verify(
        &v1_bytes,
        &VerificationPolicy::new(
            crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
            vec![v1_publisher],
        ),
    )
    .unwrap();
    ReleaseStore::open_or_create(store.path())
        .unwrap()
        .stage(
            &verified_v1,
            &v1_bytes,
            StageBudget {
                max_stage_bytes: 2 * 1024 * 1024,
                reserved_bytes: 2 * 1024 * 1024,
                host_reserve_bytes: 2 * 1024 * 1024,
            },
        )
        .unwrap();
    assert!(store
        .active_app_event_catalog("alice", "installed-2")
        .is_ok());
    assert_eq!(store.active_release_verify_count(), 3);
    assert_eq!(store.active_release_cache.cached_entry_count(), 2);

    // Uninstalling must fail closed immediately and evict only that installation's entry.
    store
        .mutate_app_installation(
            "alice",
            AppRegistryMutation::Uninstall {
                installation_id: "installed-2".into(),
                expected_generation: 1,
                now_ms: 19,
            },
        )
        .unwrap();
    assert_eq!(
        store.active_app_event_catalog("alice", "installed-2").err(),
        Some(ActiveReleaseError::NotActive)
    );
    assert_eq!(store.active_release_cache.cached_entry_count(), 1);

    // Revoking publisher trust must fail closed immediately and evict cache.
    store
        .mutate_app_publisher(
            "alice",
            AppPublisherMutation::Revoke {
                publisher_id: publisher.publisher_id.clone(),
                key_id: publisher.key_id.clone(),
                expected_revision: trust.revision(),
                decision: TrustDecision {
                    decision_id: "revoke-pub".into(),
                    authority_ref: "kernel-test".into(),
                },
                now_ms: 20,
            },
        )
        .unwrap();
    assert_eq!(
        store.active_app_event_catalog("alice", "installed").err(),
        Some(ActiveReleaseError::Untrusted)
    );
    assert_eq!(store.active_release_cache.cached_entry_count(), 0);
}
