use super::*;
use crate::durable_state::{
    app_installation_staging::AppVerifiedInstallationMutation,
    app_publishers::AppPublisherMutation,
    apps::{AppRegistryMutation, AppRegistryOutcome},
};
use chariox_app_package::{pack, verify, Limits, Manifest, TrustedPublisher, VerificationPolicy};
#[cfg(test)]
use chariox_app_runtime::managed_state::StateWrite;
use chariox_app_runtime::{
    app_catalog::AppCatalog,
    installation::{
        CapabilityApproval, CapabilityDecision, InstallationRegistry, VerifiedInstallCandidate,
    },
    publisher_trust::TrustDecision,
};
use ed25519_dalek::SigningKey;
use serde_json::json;
use std::collections::BTreeMap;
#[cfg(test)]
use std::{path::PathBuf, time::Duration};

#[cfg(test)]
pub(super) struct Fixture(PathBuf);
#[cfg(test)]
impl Fixture {
    pub(super) fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "chariox-app-state-writer-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir(&root).unwrap();
        Self(root)
    }
    pub(super) fn open(&self) -> DurableKernelStateStore {
        DurableKernelStateStore::open_owned(self.0.join("kernel.sqlite")).unwrap()
    }
}
#[cfg(test)]
impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
pub(super) fn publisher() -> TrustedPublisher {
    TrustedPublisher {
        publisher_id: "com.example".into(),
        key_id: "state-key".into(),
        public_key: SigningKey::from_bytes(&[71; 32]).verifying_key(),
    }
}
pub(super) fn decision(id: &str) -> TrustDecision {
    TrustDecision {
        decision_id: id.into(),
        authority_ref: "kernel-fixture-decision".into(),
    }
}
pub fn catalog(store: &DurableKernelStateStore) -> Arc<EventCatalog> {
    catalog_with_package(store, package())
}
pub fn tool_catalog(store: &DurableKernelStateStore) -> Arc<EventCatalog> {
    catalog_with_package(store, tool_package())
}
pub fn http_catalog(store: &DurableKernelStateStore) -> Arc<EventCatalog> {
    catalog_with_package(store, http_package())
}
pub(super) fn catalog_with_package(
    store: &DurableKernelStateStore,
    package_bytes: (Vec<u8>, TrustedPublisher),
) -> Arc<EventCatalog> {
    catalog_for_owner(store, "alice", package_bytes)
}
pub fn catalog_for_owner(
    store: &DurableKernelStateStore,
    owner: &str,
    package_bytes: (Vec<u8>, TrustedPublisher),
) -> Arc<EventCatalog> {
    catalog_for_owner_as(
        store,
        owner,
        package_bytes,
        &decision("enroll").authority_ref,
    )
}
/// As `catalog_for_owner`, for a publisher trusted on `authority`.
pub fn catalog_for_owner_as(
    store: &DurableKernelStateStore,
    owner: &str,
    package_bytes: (Vec<u8>, TrustedPublisher),
    authority: &str,
) -> Arc<EventCatalog> {
    trust_publisher_as(store, owner, authority);
    install_package(store, owner, "installed", package_bytes)
}
pub fn trust_publisher(store: &DurableKernelStateStore, owner: &str) {
    trust_publisher_as(store, owner, &decision("enroll").authority_ref);
}
pub(super) fn trust_publisher_as(store: &DurableKernelStateStore, owner: &str, authority: &str) {
    store
        .mutate_app_publisher(
            owner,
            AppPublisherMutation::Enroll {
                publisher: publisher(),
                expected_revision: 0,
                decision: TrustDecision {
                    authority_ref: authority.into(),
                    ..decision("enroll")
                },
                now_ms: 1,
            },
        )
        .unwrap();
}
/// Installs and activates `installation_id` from `package_bytes` for an
/// owner who already trusts the fixture publisher.
pub fn install_package(
    store: &DurableKernelStateStore,
    owner: &str,
    installation_id: &str,
    package_bytes: (Vec<u8>, TrustedPublisher),
) -> Arc<EventCatalog> {
    let (bytes, publisher) = package_bytes;
    let trust = store
        .trusted_app_publisher(owner, "com.example", "state-key")
        .unwrap();
    let package = chariox_app_package::verify_app(
        &bytes,
        &VerificationPolicy::new(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION, vec![publisher]),
    )
    .unwrap();
    let candidate = VerifiedInstallCandidate::from_verified(&package, &trust).unwrap();
    let AppRegistryOutcome::Update(record) = store
        .mutate_verified_app_installation(
            owner,
            AppVerifiedInstallationMutation::CreateAndStage {
                installation_id: installation_id.into(),
                candidate,
                now_ms: 1,
            },
        )
        .unwrap()
    else {
        panic!("expected stage")
    };
    let binding = {
        let mut connection = store.connection.lock().unwrap();
        InstallationRegistry::new(&mut connection)
            .staged_trust(owner, &record.token)
            .unwrap()
    };
    for operation in [
        AppRegistryMutation::Decide {
            token: record.token.clone(),
            decision: CapabilityDecision::Approved {
                approval: CapabilityApproval {
                    decision_id: "state-grant".into(),
                    authority_ref: "kernel-fixture".into(),
                },
            },
            now_ms: 2,
        },
        AppRegistryMutation::Quiesce {
            token: record.token.clone(),
            now_ms: 3,
        },
        AppRegistryMutation::MarkPrepared {
            token: record.token.clone(),
            now_ms: 4,
        },
    ] {
        store.mutate_app_installation(owner, operation).unwrap();
    }
    store
        .mutate_verified_app_installation(
            owner,
            AppVerifiedInstallationMutation::Commit {
                token: record.token,
                now_ms: 5,
            },
        )
        .unwrap();
    Arc::new(
        EventCatalog::compile(
            &package,
            Arc::new(AppCatalog::compile(&package, &binding, &trust).unwrap()),
        )
        .unwrap(),
    )
}
/// Updates the owner's installation to `package` as an approved update
/// leaves it.
pub fn update_package(
    store: &DurableKernelStateStore,
    owner: &str,
    installation_id: &str,
    package_bytes: (Vec<u8>, TrustedPublisher),
) {
    let (bytes, publisher) = package_bytes;
    let trust = store
        .trusted_app_publisher(owner, "com.example", "state-key")
        .unwrap();
    let package = verify(
        &bytes,
        &VerificationPolicy::new(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION, vec![publisher]),
    )
    .unwrap();
    let candidate = VerifiedInstallCandidate::from_verified(&package, &trust).unwrap();
    let expected_generation = store
        .get_app_installation(owner, installation_id)
        .unwrap()
        .generation;
    let AppRegistryOutcome::Update(record) = store
        .mutate_verified_app_installation(
            owner,
            AppVerifiedInstallationMutation::Stage {
                installation_id: installation_id.into(),
                expected_generation,
                candidate,
                now_ms: 10,
            },
        )
        .unwrap()
    else {
        panic!("expected stage")
    };
    for operation in [
        AppRegistryMutation::Decide {
            token: record.token.clone(),
            decision: CapabilityDecision::Approved {
                approval: CapabilityApproval {
                    decision_id: "state-update".into(),
                    authority_ref: "kernel-fixture".into(),
                },
            },
            now_ms: 11,
        },
        AppRegistryMutation::Quiesce {
            token: record.token.clone(),
            now_ms: 12,
        },
        AppRegistryMutation::MarkPrepared {
            token: record.token.clone(),
            now_ms: 13,
        },
    ] {
        store.mutate_app_installation(owner, operation).unwrap();
    }
    store
        .mutate_verified_app_installation(
            owner,
            AppVerifiedInstallationMutation::Commit {
                token: record.token,
                now_ms: 14,
            },
        )
        .unwrap();
}
pub fn inbox_package_version(version: &str, schema: u32) -> (Vec<u8>, TrustedPublisher) {
    package_build(false, false, version, schema, true, false)
}

pub fn package() -> (Vec<u8>, TrustedPublisher) {
    package_with_tools(false)
}
pub fn stage_approved_update(
    store: &DurableKernelStateStore,
    owner: &str,
    installation_id: &str,
    (bytes, publisher): (Vec<u8>, TrustedPublisher),
) {
    let trust = store
        .trusted_app_publisher(owner, "com.example", "state-key")
        .unwrap();
    let package = verify(
        &bytes,
        &VerificationPolicy::new(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION, vec![publisher]),
    )
    .unwrap();
    let AppRegistryOutcome::Update(record) = store
        .mutate_verified_app_installation(
            owner,
            AppVerifiedInstallationMutation::Stage {
                installation_id: installation_id.into(),
                expected_generation: 1,
                candidate: VerifiedInstallCandidate::from_verified(&package, &trust).unwrap(),
                now_ms: 10,
            },
        )
        .unwrap()
    else {
        panic!("expected stage")
    };
    store
        .mutate_app_installation(
            owner,
            AppRegistryMutation::Decide {
                token: record.token,
                decision: CapabilityDecision::Approved {
                    approval: CapabilityApproval {
                        decision_id: "update-grant".into(),
                        authority_ref: "kernel-fixture".into(),
                    },
                },
                now_ms: 11,
            },
        )
        .unwrap();
}
pub fn tool_package() -> (Vec<u8>, TrustedPublisher) {
    package_with_tools(true)
}
pub(super) fn package_with_tools(with_tools: bool) -> (Vec<u8>, TrustedPublisher) {
    package_with_options(with_tools, false)
}
pub fn http_package() -> (Vec<u8>, TrustedPublisher) {
    package_with_options(false, true)
}
pub(super) fn package_with_options(
    with_tools: bool,
    with_network: bool,
) -> (Vec<u8>, TrustedPublisher) {
    package_variant(with_tools, with_network, "1.0.0", 0)
}
/// Another release of the same App; `schema` > 0 declares data migrations.
pub fn release_package(
    version: &str,
    schema: u32,
    with_network: bool,
) -> (Vec<u8>, TrustedPublisher) {
    package_variant(false, with_network, version, schema)
}
pub(super) fn package_variant(
    with_tools: bool,
    with_network: bool,
    version: &str,
    schema: u32,
) -> (Vec<u8>, TrustedPublisher) {
    package_build(with_tools, with_network, version, schema, false, false)
}
/// An App that also declares the incoming event `received` (a generator
/// occurrence, or just `text`).
pub fn inbox_package() -> (Vec<u8>, TrustedPublisher) {
    package_build(false, false, "1.0.0", 0, true, false)
}
pub fn nutrition_package() -> (Vec<u8>, TrustedPublisher) {
    // Only the signed display name includes the word an owner will search for.
    let mut manifest: chariox_app_package::v2::ManifestV2 = serde_json::from_value(json!({
        "schema":"chariox.app.v2","appId":"com.example.private","version":"1.0.0","displayName":"Nutrition",
        "publisher":{"id":"com.example","keyId":"state-key","name":"Developer"},
        "appContractVersion":3,"resourcePolicy":"chariox.app.resources.v1","brokerContract":"1.2.0",
        "requiredFeatures":[],"runtime":{"engine":"node","entry":"runtime/index.mjs"},
        "build":{"language":"javascript","toolchain":"node-lts@24","sdkVersion":"0.1.0"},
        "tools":"schemas/tools.json","capabilities":{},
        "agentActions":[{"id":"meals","name":"Meals","does":"change","actions":["add"]}]
    })).unwrap();
    manifest.required_features = manifest.derive_features();
    let files = BTreeMap::from([
        (
            "runtime/index.mjs".into(),
            b"export default function register() {}".to_vec(),
        ),
        (
            "schemas/tools.json".into(),
            serde_json::to_vec(&json!({"tools":[{
                "name":"add","description":"Log a meal.",
                "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
            }]}))
            .unwrap(),
        ),
    ]);
    let key = SigningKey::from_bytes(&[71; 32]);
    let bytes =
        chariox_app_package::v2::pack(&manifest, &files, &key, &[], &Limits::default()).unwrap();
    (bytes, publisher())
}

/// A node App that may open mail connections, with the given extra capabilities.
pub fn mail_client_package(extra: serde_json::Value) -> (Vec<u8>, TrustedPublisher) {
    let mut capabilities =
        json!({"tcp":{"allowedPorts":[443,465,993],"allowDynamicHosts":true,"requireTls":true}});
    capabilities
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let mut manifest: chariox_app_package::v2::ManifestV2 = serde_json::from_value(json!({
        "schema":"chariox.app.v2","appId":"com.example.mailclient","version":"1.0.0","displayName":"Letters",
        "publisher":{"id":"com.example","keyId":"state-key","name":"Developer"},
        "appContractVersion":3,"resourcePolicy":"chariox.app.resources.v1","brokerContract":"1.2.0",
        "requiredFeatures":[],"runtime":{"engine":"node","entry":"runtime/index.mjs"},
        "build":{"language":"javascript","toolchain":"node-lts@24","sdkVersion":"0.1.0"},
        "ui":{"entry":"ui/index.html"},"capabilities":capabilities
    }))
    .unwrap();
    manifest.required_features = manifest.derive_features();
    let files = BTreeMap::from([
        (
            "runtime/index.mjs".into(),
            b"export default function register() {}".to_vec(),
        ),
        (
            "ui/index.html".into(),
            b"<!doctype html><title>Letters</title>".to_vec(),
        ),
    ]);
    let key = SigningKey::from_bytes(&[71; 32]);
    let bytes =
        chariox_app_package::v2::pack(&manifest, &files, &key, &[], &Limits::default()).unwrap();
    (bytes, publisher())
}
pub fn host_package() -> (Vec<u8>, TrustedPublisher) {
    package_build(false, false, "1.0.0", 0, false, true)
}
pub(super) fn package_build(
    with_tools: bool,
    with_network: bool,
    version: &str,
    schema: u32,
    incoming: bool,
    clipboard_write: bool,
) -> (Vec<u8>, TrustedPublisher) {
    package_build_ui(
        with_tools,
        with_network,
        version,
        schema,
        incoming,
        clipboard_write,
        0,
    )
}
/// An App whose view holds `view_bytes` of files that do not compress.
pub fn large_view_package(view_bytes: usize) -> (Vec<u8>, TrustedPublisher) {
    package_build_ui(false, false, "1.0.0", 0, false, false, view_bytes)
}
pub(super) fn package_build_ui(
    with_tools: bool,
    with_network: bool,
    version: &str,
    schema: u32,
    incoming: bool,
    clipboard_write: bool,
    view_bytes: usize,
) -> (Vec<u8>, TrustedPublisher) {
    let mut manifest: Manifest=serde_json::from_value(json!({
        "schema":"chariox.app.v1","appId":"com.example.state","version":version,
        "publisher":{"id":"com.example","keyId":"state-key","name":"Developer"},
        "sdkVersion":chariox_app_package::SUPPORTED_SDK_VERSION,"appContractVersion":1,"minKernelProtocol":crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
        "resourcePolicy":"chariox.app.resources.v1","runtime":{"engine":"node","entry":"runtime/main.js"},
        "ui":{"entry":"ui/index.html"},"events":"schemas/events.json","capabilities":{}
    })).unwrap();
    if clipboard_write {
        manifest.capabilities.clipboard = vec![chariox_app_package::ClipboardAccess::Write];
    }
    if with_network {
        manifest.capabilities.network = vec![chariox_app_package::NetworkDestination {
            origin: "https://api.example.com".into(),
            methods: vec![
                chariox_app_package::HttpMethod::Get,
                chariox_app_package::HttpMethod::Post,
            ],
            credential: None,
            routes: Vec::new(),
        }];
    }
    let mut files = BTreeMap::from([
        (
            "runtime/main.js".into(),
            b"export default function register() {}".to_vec(),
        ),
        (
            "ui/index.html".into(),
            b"<!doctype html><title>State fixture</title>".to_vec(),
        ),
        ("schemas/events.json".into(), {
            let mut events = vec![json!({
                "name":"changed","direction":"outgoing","schemaVersion":1,
                "payloadSchema":{"type":"object","additionalProperties":false,
                    "required":["text"],"properties":{"text":{"type":"string"}}}
            })];
            if incoming {
                events.push(json!({"name":"received","direction":"incoming",
                        "schemaVersion":1,"payloadSchema":{"type":"object","additionalProperties":false,
                        "properties":{"text":{"type":"string"},"source":{},"occurred_at":{"type":"string"},
                            "metadata":{},"artifacts":{"type":"array"},"reply_context":{},
                            "pull_request":{"type":"integer"},"repository":{"type":"string"}},
                        "x-chariox-options":[
                            {"name":"pr","label":"PR number","type":"number","field":"pull_request"},
                            {"name":"repo","label":"Repository","type":"text","field":"repository"}]}}));
            }
            serde_json::to_vec(&json!({ "events": events })).unwrap()
        }),
    ]);
    if schema > 0 {
        manifest.migrations = Some(chariox_app_package::Migrations {
            directory: "migrations".into(),
            target_version: schema,
            steps: (0..schema)
                .map(|from| chariox_app_package::Migration {
                    from,
                    to: from + 1,
                    entry: format!("migrations/{}.js", from + 1),
                })
                .collect(),
        });
        for step in 1..=schema {
            files.insert(
                format!("migrations/{step}.js"),
                b"export default function migrate() {}".to_vec(),
            );
        }
    }
    if incoming {
        // It may act through a granted dummy connection.
        manifest.capabilities.connections = vec![chariox_app_package::ConnectionAccess {
            generator: "dev.chariox.dummy".into(),
            actions: vec!["dummy.ping".into()],
        }];
    }
    if with_tools {
        manifest.tools = Some("schemas/tools.json".into());
        files.insert("schemas/tools.json".into(), serde_json::to_vec(&json!({"tools":[{
            "name":"echo", "description":"Fixed native tool fixture",
            "inputSchema":{"type":"object","additionalProperties":false,"required":["text"],"properties":{"text":{"type":"string"}}},
            "outputSchema":{"type":"object","additionalProperties":false,"required":["ok"],"properties":{"ok":{"type":"boolean"}}}
        }]})).unwrap());
    }
    let mut noise = 0x9e37_79b9_7f4a_7c15u64;
    for (index, start) in (0..view_bytes).step_by(512 * 1024).enumerate() {
        let bytes = (0..(view_bytes - start).min(512 * 1024))
            .map(|_| {
                noise ^= noise << 13;
                noise ^= noise >> 7;
                noise ^= noise << 17;
                (noise >> 24) as u8
            })
            .collect();
        files.insert(format!("ui/data-{index}.bin"), bytes);
    }
    let bytes = pack(
        &manifest,
        &files,
        &SigningKey::from_bytes(&[71; 32]),
        &Limits::default(),
    )
    .unwrap();
    (bytes, publisher())
}
#[cfg(test)]
pub(super) fn budget() -> AppOperationBudget {
    AppOperationBudget::fixture(
        tokio::time::Instant::now() + Duration::from_secs(30),
        || false,
    )
}
#[cfg(test)]
pub(super) fn put(value: i32) -> AppStateOperation {
    AppStateOperation::Transaction {
        changes: StateChanges::new(
            0,
            vec![],
            vec![StateWrite::Put {
                key: "count".into(),
                value: json!(value),
            }],
        )
        .unwrap(),
        occurrences: Vec::new(),
        wakes: Vec::new(),
        wakes_count_as_use: false,
    }
}
#[cfg(test)]
pub(super) fn read() -> AppStateOperation {
    AppStateOperation::Get {
        key: "count".into(),
    }
}
