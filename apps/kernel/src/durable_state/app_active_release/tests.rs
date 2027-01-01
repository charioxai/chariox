// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use crate::durable_state::app_installation_staging::AppVerifiedInstallationMutation;
use crate::durable_state::app_publishers::AppPublisherMutation;
use crate::durable_state::apps::{AppRegistryMutation, AppRegistryOutcome};
use crate::durable_state::DurableKernelStateStore;
use chariox_app_package::verify_app as verify;
use chariox_app_package::VerificationPolicy;
use chariox_app_package::VerifiedApp as _;
use chariox_app_runtime::installation::{
    CapabilityApproval, CapabilityDecision, VerifiedInstallCandidate,
};
use chariox_app_runtime::publisher_trust::TrustDecision;
use chariox_app_runtime::release_store::ReleaseStore;
use chariox_app_runtime::release_store::StageBudget;

#[test]
fn concurrent_startup_and_feed_reads_share_one_release_verification() {
    let scratch = crate::test_temp_dir::TestTempDir::new("active-release-startup");
    let store = DurableKernelStateStore::open_owned(scratch.path().join("kernel.sqlite")).unwrap();
    crate::durable_state::app_state::fixture_staged_inbox_installation(&store, "alice");

    let start = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                start.wait();
                store
                    .active_app_event_catalog("alice", "installed")
                    .unwrap();
            });
        }
    });
    assert_eq!(store.active_release_verify_count(), 1);
}

#[test]
fn active_release_metadata_cache_verifies_once_and_invalidates_on_upgrade_trust_and_uninstall() {
    let scratch = crate::test_temp_dir::TestTempDir::new("active-release-cache");
    let store = DurableKernelStateStore::open_owned(scratch.path().join("kernel.sqlite")).unwrap();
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

/// Row 2978: an App newer than this Chariox waits for Chariox, not for the Store.
#[test]
fn active_release_of_a_newer_app_contract_asks_for_a_newer_chariox() {
    let newer = chariox_app_package::v2::APP_CONTRACT_VERSION_V2 + 1;
    let (_scratch, store) = store_with_app_contract(newer);
    let refused = ActiveReleaseError::NeedsNewerChariox;
    let release = store.active_app_release("alice", "installed").unwrap();
    assert_eq!(release.verify().err(), Some(refused));
    for _ in 0..3 {
        assert_eq!(
            store.active_app_version_refusal("alice", "installed"),
            Some(refused)
        );
        assert!(
            !store.active_app_needs_update("alice", "installed"),
            "no update from the Store repairs an App that is too new"
        );
    }
    assert_eq!(
        store.active_release_verify_count(),
        1,
        "the answer is remembered like the one for an old App"
    );
    let view = store
        .app_view_release_without_files("alice", "installed")
        .err()
        .unwrap();
    assert_eq!(
        view,
        crate::durable_state::app_view_assets::AppViewAssetsError::Release(refused)
    );
    assert!(view.message().contains("Update Chariox on this machine"));
    assert_ne!(
        crate::local::AppRequestErrorCode::from(refused),
        crate::local::AppRequestErrorCode::AppUpdateRequired
    );
}

/// An installed App whose stored release is signed for `contract`, as it stands after this
/// machine's Chariox changed under it.
fn store_with_app_contract(
    contract: u32,
) -> (crate::test_temp_dir::TestTempDir, DurableKernelStateStore) {
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::PermissionsExt;

    let scratch = crate::test_temp_dir::TestTempDir::new("active-release-contract");
    let db_path = scratch.path().join("kernel.sqlite");
    let store = DurableKernelStateStore::open_owned(db_path.clone()).unwrap();
    crate::durable_state::app_state::fixture_staged_inbox_installation(&store, "alice");

    // Replace the staged archive with a valid signature from the same trusted
    // publisher carrying the other App contract.
    let key = ed25519_dalek::SigningKey::from_bytes(&[71; 32]);
    let mut manifest: chariox_app_package::v2::ManifestV2 = serde_json::from_value(serde_json::json!({
        "schema": chariox_app_package::v2::APP_SCHEMA_V2,
        "appId": "com.example.old.contract",
        "version": "1.0.0",
        "publisher": { "id": "com.example", "keyId": "state-key", "name": "Example" },
        "appContractVersion": contract,
        "resourcePolicy": "chariox.app.resources.v1",
        "brokerContract": "1.0.0",
        "requiredFeatures": ["node-v8"],
        "runtime": { "engine": "node", "entry": "runtime/index.mjs" },
        "build": { "language": "javascript", "toolchain": "node-lts@22", "sdkVersion": "0.1.0" },
        "ui": { "entry": "ui/index.html" },
        "capabilities": {}
    }))
    .unwrap();
    manifest.required_features = manifest.derive_features();
    let files = std::collections::BTreeMap::from([
        (
            "runtime/index.mjs".into(),
            b"export default { register() {} };\n".to_vec(),
        ),
        (
            "ui/index.html".into(),
            b"<!doctype html><p>old</p>".to_vec(),
        ),
    ]);
    let old_contract_bytes = chariox_app_package::v2::pack(
        &manifest,
        &files,
        &key,
        &[],
        &chariox_app_package::Limits::default(),
    )
    .unwrap();

    let old_digest = store
        .active_app_release("alice", "installed")
        .unwrap()
        .binding()
        .package_digest()
        .to_owned();
    let new_hex = format!("{:x}", Sha256::digest(&old_contract_bytes));
    let new_digest = format!("sha256:{new_hex}");
    let releases_root = scratch.path().join(format!(
        "app-releases-{:x}",
        Sha256::digest(db_path.file_name().unwrap().as_encoded_bytes())
    ));
    let dir = releases_root.join(&new_hex);
    let archive_path = dir.join("envelope.cxapp");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(&archive_path, &old_contract_bytes).unwrap();
    std::fs::set_permissions(&archive_path, std::fs::Permissions::from_mode(0o400)).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute(
        "UPDATE app_installations SET active_json = replace(active_json, ?1, ?2) WHERE installation_id = 'installed'",
        rusqlite::params![&old_digest, &new_digest],
    )
    .unwrap();
    conn.execute(
        "UPDATE app_installation_updates SET record_json = replace(record_json, ?1, ?2) WHERE installation_id = 'installed'",
        rusqlite::params![&old_digest, &new_digest],
    )
    .unwrap();
    conn.execute(
        "UPDATE app_installation_stage_trust SET package_digest = ?1 WHERE installation_id = 'installed'",
        rusqlite::params![&new_digest],
    )
    .unwrap();
    drop(conn);

    (scratch, store)
}

#[test]
fn active_release_reports_incompatible_contract_for_old_app_contract() {
    let (_scratch, store) = store_with_app_contract(2);
    let release = store.active_app_release("alice", "installed").unwrap();
    assert_eq!(
        release.verify().err(),
        Some(ActiveReleaseError::IncompatibleContract)
    );
    assert!(store.active_app_needs_update("alice", "installed"));
    assert_eq!(
        store.active_app_event_catalog("alice", "installed").err(),
        Some(ActiveReleaseError::IncompatibleContract)
    );
    assert_eq!(
        store
            .app_view_release_without_files("alice", "installed")
            .err(),
        Some(
            crate::durable_state::app_view_assets::AppViewAssetsError::Release(
                ActiveReleaseError::IncompatibleContract
            )
        )
    );
}

fn signed_v2_contract_fixture(
    version: &str,
    contract_version: u32,
) -> (Vec<u8>, chariox_app_package::TrustedPublisher) {
    use chariox_app_package::v2::{
        ActionDoes, AgentActionGroup, Build, ManifestV2, RequiredFeature, RuntimeV2,
    };
    use chariox_app_package::{Capabilities, Limits, Publisher, TrustedPublisher, Ui};
    use ed25519_dalek::SigningKey;
    use std::collections::BTreeMap;

    let key = SigningKey::from_bytes(&[91u8; 32]);
    let publisher = TrustedPublisher {
        publisher_id: "com.example.row2350".into(),
        key_id: "k1".into(),
        public_key: key.verifying_key(),
    };
    let manifest = ManifestV2 {
        schema: "chariox.app.v2".into(),
        app_id: "com.example.row2350.notes".into(),
        version: version.into(),
        display_name: Some("Legacy Notes".into()),
        icon: None,
        publisher: Publisher {
            id: publisher.publisher_id.clone(),
            key_id: publisher.key_id.clone(),
            name: "Row 2350 Publisher".into(),
        },
        app_contract_version: contract_version,
        resource_policy: "chariox.app.resources.v1".into(),
        world: None,
        broker_contract: Some("1.1.0".into()),
        required_features: vec![RequiredFeature::NodeV8],
        runtime: RuntimeV2::Node {
            entry: "runtime/index.mjs".into(),
        },
        build: Build {
            language: "javascript".into(),
            toolchain: "node-lts@24".into(),
            sdk_version: "0.1.0".into(),
        },
        ui: Some(Ui {
            entry: "ui/index.html".into(),
            agent_panel: None,
            links: Default::default(),
            window_mode: Default::default(),
        }),
        tools: Some("schemas/tools.json".into()),
        events: None,
        actions: None,
        ui_actions: None,
        agent_actions: vec![AgentActionGroup {
            id: "all".into(),
            name: "Use Notes".into(),
            does: ActionDoes::Read,
            labels: Default::default(),
            per: Vec::new(),
            actions: vec!["ping".into()],
        }],
        capabilities: Capabilities::default(),
        migrations: None,
        idempotent_tools: vec!["ping".into()],
    };
    let tools = serde_json::json!({
        "tools": [{
            "name": "ping",
            "description": "Ping",
            "inputSchema": { "type": "object", "additionalProperties": false, "properties": {} },
            "outputSchema": { "type": "object", "additionalProperties": false, "properties": { "ok": { "type": "boolean" } }, "required": ["ok"] }
        }]
    });
    let files = BTreeMap::from([
        (
            "runtime/index.mjs".into(),
            b"export default { register(r) { r.tool('ping'); }, async callTool() { return '{\"ok\":true}'; }, async deliverEvent() { return 'null'; }, async lifecycle() { return null; }, async deliverWake() {} };".to_vec(),
        ),
        (
            "ui/index.html".into(),
            b"<!doctype html><main>Legacy Notes</main>".to_vec(),
        ),
        (
            "schemas/tools.json".into(),
            serde_json::to_vec(&tools).unwrap(),
        ),
    ]);
    let bytes = chariox_app_package::v2::pack(&manifest, &files, &key, &[], &Limits::default())
        .expect("pack v2 fixture");
    (bytes, publisher)
}

#[test]
fn row_2350_old_contract_active_release_reports_needs_update_and_caches_until_upgraded() {
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::PermissionsExt;

    let scratch = crate::test_temp_dir::TestTempDir::new("row-2350-old-contract");
    let db_path = scratch.path().join("kernel.sqlite");
    let store = DurableKernelStateStore::open_owned(db_path.clone()).unwrap();

    // 1. Install a valid contract-3 package at generation 1, then replace its stored
    // archive and SQLite active digest with a signed contract-2 package (exact state
    // left on disk after a kernel switches from contract 2 to contract 3).
    let (v3_bytes, publisher) =
        signed_v2_contract_fixture("1.0.0", chariox_app_package::v2::APP_CONTRACT_VERSION_V2);
    let verified_v3 = verify(
        &v3_bytes,
        &VerificationPolicy::new(
            crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
            vec![publisher.clone()],
        ),
    )
    .unwrap();
    ReleaseStore::open_or_create(store.path())
        .unwrap()
        .stage(
            &verified_v3,
            &v3_bytes,
            StageBudget {
                max_stage_bytes: 2 * 1024 * 1024,
                reserved_bytes: 2 * 1024 * 1024,
                host_reserve_bytes: 2 * 1024 * 1024,
            },
        )
        .unwrap();
    store
        .mutate_app_publisher(
            "alice",
            AppPublisherMutation::Enroll {
                publisher: publisher.clone(),
                expected_revision: 0,
                decision: TrustDecision {
                    decision_id: "enroll-2350".into(),
                    authority_ref: "kernel-test".into(),
                },
                now_ms: 1,
            },
        )
        .unwrap();
    let trust = store
        .trusted_app_publisher("alice", &publisher.publisher_id, &publisher.key_id)
        .unwrap();
    let candidate_v1 = VerifiedInstallCandidate::from_verified(&verified_v3, &trust).unwrap();
    let AppRegistryOutcome::Update(staged_v1) = store
        .mutate_verified_app_installation(
            "alice",
            AppVerifiedInstallationMutation::CreateAndStage {
                installation_id: "old-notes".into(),
                candidate: candidate_v1,
                now_ms: 2,
            },
        )
        .unwrap()
    else {
        panic!("expected staged first install");
    };
    store
        .mutate_app_installation(
            "alice",
            AppRegistryMutation::Decide {
                token: staged_v1.token.clone(),
                decision: CapabilityDecision::Approved {
                    approval: CapabilityApproval {
                        decision_id: "approve-v1".into(),
                        authority_ref: "kernel-test".into(),
                    },
                },
                now_ms: 3,
            },
        )
        .unwrap();
    store
        .mutate_app_installation(
            "alice",
            AppRegistryMutation::Quiesce {
                token: staged_v1.token.clone(),
                now_ms: 4,
            },
        )
        .unwrap();
    store
        .mutate_app_installation(
            "alice",
            AppRegistryMutation::MarkPrepared {
                token: staged_v1.token.clone(),
                now_ms: 5,
            },
        )
        .unwrap();
    store
        .mutate_verified_app_installation(
            "alice",
            AppVerifiedInstallationMutation::Commit {
                token: staged_v1.token,
                now_ms: 6,
            },
        )
        .unwrap();

    // Plant the signed contract-2 archive into the release store and point generation 1 at it.
    let (v2_bytes, _) = signed_v2_contract_fixture("1.0.0", 2);
    let v2_hex = format!("{:x}", Sha256::digest(&v2_bytes));
    let v2_digest = format!("sha256:{v2_hex}");
    let releases_dir = db_path.parent().unwrap().join(format!(
        "app-releases-{:x}",
        Sha256::digest(db_path.file_name().unwrap().as_encoded_bytes())
    ));
    let entry_dir = releases_dir.join(&v2_hex);
    std::fs::create_dir_all(&entry_dir).unwrap();
    let archive_path = entry_dir.join("envelope.cxapp");
    std::fs::write(&archive_path, &v2_bytes).unwrap();
    std::fs::set_permissions(&archive_path, std::fs::Permissions::from_mode(0o400)).unwrap();
    std::fs::set_permissions(&entry_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let active_json: String = conn
            .query_row(
                "SELECT active_json FROM app_installations WHERE installation_id = 'old-notes'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let mut active_val: serde_json::Value = serde_json::from_str(&active_json).unwrap();
        active_val["release"]["package_digest"] = serde_json::Value::String(v2_digest.clone());
        conn.execute(
            "UPDATE app_installations SET active_json = ?1 WHERE installation_id = 'old-notes'",
            [serde_json::to_string(&active_val).unwrap()],
        )
        .unwrap();
        conn.execute(
            "UPDATE app_installation_stage_trust SET package_digest = ?1 WHERE installation_id = 'old-notes' AND generation = 1",
            [&v2_digest],
        )
        .unwrap();
        let update_json: String = conn
            .query_row(
                "SELECT record_json FROM app_installation_updates WHERE installation_id = 'old-notes' AND generation = 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let mut update_val: serde_json::Value = serde_json::from_str(&update_json).unwrap();
        update_val["release"]["package_digest"] = serde_json::Value::String(v2_digest.clone());
        conn.execute(
            "UPDATE app_installation_updates SET record_json = ?1 WHERE installation_id = 'old-notes' AND generation = 1",
            [serde_json::to_string(&update_val).unwrap()],
        )
        .unwrap();
    }

    // 2. Active release verification distinguishes IncompatibleContract and maps to AppUpdateRequired.
    let active = store.active_app_release("alice", "old-notes").unwrap();
    assert_eq!(
        active.verify().err(),
        Some(ActiveReleaseError::IncompatibleContract)
    );
    assert_eq!(
        crate::local::AppRequestErrorCode::from(ActiveReleaseError::IncompatibleContract),
        crate::local::AppRequestErrorCode::AppUpdateRequired
    );
    assert_eq!(
        store
            .app_view_release_without_files("alice", "old-notes")
            .unwrap_err(),
        crate::durable_state::app_view_assets::AppViewAssetsError::Release(
            ActiveReleaseError::IncompatibleContract
        )
    );

    // 3. Projection reports needs_update=true and caches the IncompatibleContract check.
    assert_eq!(store.active_release_verify_count(), 0);
    for _ in 0..4 {
        assert!(store.active_app_needs_update("alice", "old-notes"));
        let inst = store.get_app_installation("alice", "old-notes").unwrap();
        let projected = crate::runtime::app_control::projection::installation_with_events(
            &store, "alice", inst,
        );
        assert!(projected.needs_update, "projection must flag needs_update");
    }
    assert_eq!(
        store.active_release_verify_count(),
        1,
        "IncompatibleContract result must be cached across ListAppInstallations polls"
    );

    // 4. Upgrading to a contract-3 package (v1.1.0) immediately clears needs_update.
    let (v3_new_bytes, _) =
        signed_v2_contract_fixture("1.1.0", chariox_app_package::v2::APP_CONTRACT_VERSION_V2);
    let verified_new = verify(
        &v3_new_bytes,
        &VerificationPolicy::new(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION, vec![publisher]),
    )
    .unwrap();
    ReleaseStore::open_or_create(store.path())
        .unwrap()
        .stage(
            &verified_new,
            &v3_new_bytes,
            StageBudget {
                max_stage_bytes: 2 * 1024 * 1024,
                reserved_bytes: 2 * 1024 * 1024,
                host_reserve_bytes: 2 * 1024 * 1024,
            },
        )
        .unwrap();
    let candidate_v2 = VerifiedInstallCandidate::from_verified(&verified_new, &trust).unwrap();
    let AppRegistryOutcome::Update(staged_v2) = store
        .mutate_verified_app_installation(
            "alice",
            AppVerifiedInstallationMutation::Stage {
                installation_id: "old-notes".into(),
                expected_generation: 1,
                candidate: candidate_v2,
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
                token: staged_v2.token.clone(),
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
                token: staged_v2.token.clone(),
                now_ms: 12,
            },
        )
        .unwrap();
    store
        .mutate_app_installation(
            "alice",
            AppRegistryMutation::MarkPrepared {
                token: staged_v2.token.clone(),
                now_ms: 13,
            },
        )
        .unwrap();
    store
        .mutate_verified_app_installation(
            "alice",
            AppVerifiedInstallationMutation::Commit {
                token: staged_v2.token,
                now_ms: 14,
            },
        )
        .unwrap();

    assert!(!store.active_app_needs_update("alice", "old-notes"));
    let inst = store.get_app_installation("alice", "old-notes").unwrap();
    let projected =
        crate::runtime::app_control::projection::installation_with_events(&store, "alice", inst);
    assert!(!projected.needs_update);
    assert!(store
        .app_view_release_without_files("alice", "old-notes")
        .is_ok());
    assert_eq!(store.active_release_verify_count(), 2);

    // Restore directory write bit so TestTempDir cleanup removes the planted entry cleanly.
    let _ = std::fs::set_permissions(&entry_dir, std::fs::Permissions::from_mode(0o700));
    let _ = std::fs::set_permissions(&archive_path, std::fs::Permissions::from_mode(0o600));
}
