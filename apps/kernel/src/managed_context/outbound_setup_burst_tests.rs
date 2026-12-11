//! Row 980: a burst of newly acquired machines sets up side by side, and packages left by copies
//! that stopped never stand in the way of a new setup.
use super::tests::{persisted_test_ticket, write_persisted_test_artifact};
use super::*;

// Row 980: a burst of acquired machines sets up side by side.
#[test]
fn a_burst_of_login_setups_starts_side_by_side() {
    let store = ManagedContextOutboundOperationStore::default();
    let logins = ManagedKernelContextPlan::provider_accounts_for_tests(
        "context-logins",
        "source-kernel",
        &"a".repeat(64),
        &[("codex", "profile-1")],
    )
    .package_binding();
    let burst = (0..8)
        .map(|index| {
            store
                .start(
                    &format!("context-boat-{index}"),
                    &logins.plan_digest,
                    false,
                    transfer_slots_for(&logins),
                )
                .expect("every setup of an eight-machine burst is admitted")
                .1
                .expect("and runs now")
        })
        .collect::<Vec<_>>();
    let error = store
        .start("context-boat-8", &logins.plan_digest, false, 1)
        .expect_err("a ninth setup waits for a slot");
    assert!(error_is_retryable(&error));
    drop(burst);
}

#[test]
fn bulk_copies_run_two_at_a_time_beside_login_setups() {
    let store = ManagedContextOutboundOperationStore::default();
    let bulk = transfer_slots_for(
        &persisted_test_ticket("context-bulk")
            .context_plan
            .package_binding(),
    );
    assert_eq!(bulk, BULK_TRANSFER_SLOTS);
    let (_, first) = store
        .start("context-1", "sha256:one", false, bulk)
        .expect("first start");
    let (_, logins) = store
        .start("context-logins", "sha256:logins", false, 1)
        .expect("a login setup runs beside a bulk copy");
    assert!(first.is_some() && logins.is_some());
    assert!(
        store.start("context-2", "sha256:two", false, bulk).is_err(),
        "a second bulk copy waits while a login setup holds part of its room"
    );
    drop(logins);
    store.finish("context-logins");
    let (_, second) = store
        .start("context-2", "sha256:two", false, bulk)
        .expect("second start");
    assert!(second.is_some());
    assert!(store
        .start("context-3", "sha256:three", false, bulk)
        .is_err());
    drop(first);
    store.finish("context-1");
    assert!(store
        .start("context-3", "sha256:three", false, bulk)
        .expect("slot released")
        .1
        .is_some());
}

// Row 980: packages left by copies that stopped never refuse a new setup or the store itself.
#[test]
fn packages_of_stopped_copies_never_refuse_a_new_setup() {
    let parent = std::env::temp_dir().join(format!(
        "chariox-managed-context-outbound-retained-test-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    let _cleanup = ArtifactRootCleanup::new(parent.clone());
    let store = ManagedContextOutboundOperationStore::open(parent.clone()).expect("store");
    let now = crate::session::unix_epoch_ms();
    let stopped = RETAINED_OUTBOUND_ARTIFACT_ROOM + 2;
    for index in 0..stopped {
        let context_id = format!("context-stopped-{index:02}");
        write_persisted_test_artifact(
            &parent.join(&context_id),
            &persisted_test_ticket(&context_id),
            now.saturating_sub(60_000).saturating_add(index as u64),
            Some(b"package"),
        );
    }
    ManagedContextOutboundOperationStore::open(parent.clone())
        .expect("a restart keeps working with packages of stopped copies on disk");
    let provider_accounts = crate::account_profile::ProviderAccountProfileRegistry::open(
        parent.with_extension("accounts.json"),
    )
    .expect("account registry");
    let _accounts = crate::test_support::TestTempPath::new(parent.with_extension("accounts.json"));

    // The oldest stopped copy resumes: its own package is never the one retired.
    let resumed = persisted_test_ticket("context-stopped-00");
    let restored = prepare_managed_context_package(
        &DaemonConfig::for_tests(),
        &store,
        &provider_accounts,
        &resumed,
    )
    .expect("the resumed copy finds its package");
    assert_eq!(restored.artifact_root, parent.join("context-stopped-00"));
    assert!(parent.join("context-stopped-01/retired").is_file());
    assert!(!parent
        .join("context-stopped-01/managed-context.pkg")
        .exists());
    for index in 2..stopped {
        let root = parent.join(format!("context-stopped-{index:02}"));
        assert!(
            !root.join("retired").exists(),
            "{index} is among the newest"
        );
        assert!(root.join("managed-context.pkg").is_file());
    }

    // A new setup is never told to wait for them.
    if let Err(error) = prepare_managed_context_package(
        &DaemonConfig::for_tests(),
        &store,
        &provider_accounts,
        &persisted_test_ticket("context-new"),
    ) {
        assert!(
            !error.to_string().contains("quota"),
            "stopped copies must not refuse a new setup: {error}"
        );
    }
}

// Row 980: a package with a kernel copy or source projects can be large, so only two are kept.
#[test]
fn only_the_two_newest_bulk_packages_of_stopped_copies_are_kept() {
    let parent = std::env::temp_dir().join(format!(
        "chariox-managed-context-outbound-bulk-retained-test-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    let _cleanup = ArtifactRootCleanup::new(parent.clone());
    let store = ManagedContextOutboundOperationStore::open(parent.clone()).expect("store");
    let now = crate::session::unix_epoch_ms();
    for index in 0..3_u64 {
        let context_id = format!("context-bulk-{index}");
        let ticket = persisted_test_ticket(&context_id);
        let root = parent.join(&context_id);
        write_persisted_test_artifact(&root, &ticket, now, Some(b"package"));
        let mut bulk = super::tests::persisted_test_artifact(
            &ticket,
            now.saturating_sub(60_000).saturating_add(index),
            7,
        );
        bulk.development_archive_sha256s = vec!["d".repeat(64)];
        crate::config::write_private_file(
            &root.join("state.json"),
            &serde_json::to_vec(&bulk).expect("state JSON"),
        )
        .expect("persist state");
    }
    let logins = "context-logins";
    write_persisted_test_artifact(
        &parent.join(logins),
        &persisted_test_ticket(logins),
        now.saturating_sub(120_000),
        Some(b"package"),
    );
    let provider_accounts = crate::account_profile::ProviderAccountProfileRegistry::open(
        parent.with_extension("accounts.json"),
    )
    .expect("account registry");
    let _accounts = crate::test_support::TestTempPath::new(parent.with_extension("accounts.json"));
    // Any preparation trims what is kept; its own outcome is not the subject here.
    let _ = prepare_managed_context_package(
        &DaemonConfig::for_tests(),
        &store,
        &provider_accounts,
        &persisted_test_ticket("context-new"),
    );
    assert!(parent.join("context-bulk-0/retired").is_file());
    for kept in ["context-bulk-1", "context-bulk-2"] {
        assert!(!parent.join(kept).join("retired").exists(), "{kept}");
        assert!(parent.join(kept).join("managed-context.pkg").is_file());
    }
    assert!(
        parent.join(logins).join("retired").is_file(),
        "the two bulk packages took the room"
    );
}
