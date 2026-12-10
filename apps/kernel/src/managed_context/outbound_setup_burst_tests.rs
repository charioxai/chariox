//! Row 980: a burst of newly rented machines sets up side by side, and packages left by copies
//! that stopped never stand in the way of a new setup.
use super::tests::{persisted_test_ticket, write_persisted_test_artifact};
use super::*;

#[test]
fn a_burst_of_login_setups_starts_side_by_side() {
    let store = ManagedContextOutboundOperationStore::default();
    let burst = (0..8)
        .map(|index| {
            store
                .start(&format!("context-boat-{index}"), "sha256:logins", false)
                .expect("every setup of an eight-machine burst is admitted")
                .1
                .expect("and runs now")
        })
        .collect::<Vec<_>>();
    drop(burst);
}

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
    for index in 0..2 {
        let context_id = format!("context-stopped-{index:02}");
        write_persisted_test_artifact(
            &parent.join(&context_id),
            &persisted_test_ticket(&context_id),
            now.saturating_sub(60_000).saturating_add(index as u64),
            Some(b"package"),
        );
    }
    let provider_accounts = crate::account_profile::ProviderAccountProfileRegistry::open(
        parent.with_extension("accounts.json"),
    )
    .expect("account registry");
    let _accounts = crate::test_support::TestTempPath::new(parent.with_extension("accounts.json"));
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
    write_persisted_test_artifact(
        &parent.join("context-stopped-02"),
        &persisted_test_ticket("context-stopped-02"),
        now,
        Some(b"package"),
    );
    ManagedContextOutboundOperationStore::open(parent.clone())
        .expect("a restart keeps working with packages of stopped copies on disk");
}
