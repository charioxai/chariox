//! The normal local pack/validate commands also build portable reference Apps.
//! Keep the same held file identities and publisher enrollment rules as v1.
use std::{collections::BTreeSet, path::Path};

use serde_json::{json, Value};

use super::{fs, keys, read_bundle_open, PublisherFile};
use crate::{
    json as package_json,
    v2::{self, ManifestV2, PolicyV2, RequiredFeature, SupportedWorld},
    ErrorCode, Limits, PackageError, Result, TrustedPublisher,
};

pub(super) fn generate_manifest(
    options: super::ManifestOptions,
    limits: &Limits,
) -> Result<ManifestV2> {
    let needs_1_1 = options.capabilities.event_routing.is_some()
        || options.capabilities.schedules.is_some()
        || options.capabilities.workspace.is_some();
    let needs_1_2 = options.capabilities.tcp.is_some();
    let is_node_entry = options.runtime_entry != "runtime/main.js"
        && (options.runtime_entry.ends_with(".mjs") || options.runtime_entry.ends_with(".js"));
    let (world, broker_contract, runtime, build) = if is_node_entry {
        (
            None,
            Some(
                if needs_1_2 {
                    v2::BROKER_CONTRACT_1_2
                } else if needs_1_1 {
                    v2::BROKER_CONTRACT_1_1
                } else {
                    v2::BROKER_CONTRACT_1_0
                }
                .into(),
            ),
            v2::RuntimeV2::Node {
                entry: options.runtime_entry,
            },
            v2::Build {
                language: "typescript".into(),
                toolchain: "node-lts@24".into(),
                sdk_version: "0.1.0".into(),
            },
        )
    } else {
        (
            Some(
                if needs_1_1 {
                    v2::APP_WORLD_1_1
                } else {
                    v2::APP_WORLD
                }
                .into(),
            ),
            None,
            v2::RuntimeV2::Wasm {
                component: if options.runtime_entry == "runtime/main.js" {
                    "runtime/app.wasm".into()
                } else {
                    options.runtime_entry
                },
            },
            v2::Build {
                language: "rust".into(),
                toolchain: "chariox-app-sdk-tools".into(),
                sdk_version: "0.1.0".into(),
            },
        )
    };
    let mut manifest = ManifestV2 {
        schema: v2::APP_SCHEMA_V2.into(),
        app_id: options.app_id,
        version: options.version,
        display_name: None,
        icon: None,
        publisher: options.publisher,
        app_contract_version: v2::APP_CONTRACT_VERSION_V2,
        resource_policy: crate::RESOURCE_POLICY.into(),
        world,
        broker_contract,
        required_features: Vec::new(),
        idempotent_tools: Vec::new(),
        runtime,
        build,
        ui: crate::Ui {
            entry: options.ui_entry,
            agent_panel: None,
            window_mode: None,
            links: Vec::new(),
        },
        tools: options.tools,
        events: options.events,
        actions: options.actions,
        ui_actions: None,
        capabilities: options.capabilities,
        migrations: None,
    };
    manifest.required_features = manifest.derive_features();
    manifest.validate(limits)?;
    Ok(manifest)
}

const CONTROL_ENTRIES: usize = 3;

fn policy(publisher: TrustedPublisher, limits: &Limits) -> PolicyV2 {
    let mut policy = PolicyV2::new(
        BTreeSet::from([
            RequiredFeature::WasmComponent,
            RequiredFeature::NodeV8,
            RequiredFeature::UiActions,
            RequiredFeature::AgentPanel,
            RequiredFeature::Connections,
            RequiredFeature::DirectedEvents,
            RequiredFeature::CredentialedHttp,
            RequiredFeature::EventRouting,
            RequiredFeature::Schedules,
            RequiredFeature::Workspace,
            RequiredFeature::TcpTls,
            RequiredFeature::Voice,
        ]),
        vec![
            SupportedWorld {
                name: "chariox:app/app".into(),
                major: 1,
                minor: 1,
            },
            SupportedWorld {
                name: "chariox:app/migration".into(),
                major: 1,
                minor: 0,
            },
        ],
        vec![publisher],
    );
    policy.limits = limits.clone();
    policy
}

pub(super) fn is_manifest(path: &Path, limits: &Limits) -> Result<bool> {
    let bytes = fs::read(path, limits.max_metadata_bytes, false)?;
    let value: Value = package_json::read_json(
        &bytes,
        limits.max_metadata_bytes,
        limits,
        ErrorCode::InvalidManifest,
        false,
    )?;
    Ok(value["schema"] == v2::APP_SCHEMA_V2)
}

pub(super) fn pack_directory(
    bundle: &Path,
    manifest: &Path,
    private_key: &Path,
    output: &Path,
    limits: &Limits,
) -> Result<Value> {
    let bytes = fs::read(manifest, limits.max_metadata_bytes, false)?;
    let manifest: ManifestV2 = package_json::read_json(
        &bytes,
        limits.max_metadata_bytes,
        limits,
        ErrorCode::InvalidManifest,
        false,
    )?;
    manifest.validate(limits)?;
    let bundle = fs::Directory::open(bundle)?;
    let signing = keys::read_signing_key(private_key)?;
    let destination = fs::Destination::open(output, false)?;
    fs::outside_bundle(&bundle, &signing.directory)?;
    fs::outside_bundle(&bundle, &destination.directory)?;
    if manifest.publisher.key_id != keys::key_id(&signing.key.verifying_key()) {
        return Err(PackageError::new(
            ErrorCode::InvalidDeveloperKey,
            "manifest publisher key ID does not match the private signing key",
        ));
    }
    let files = read_bundle_open(&bundle, limits, Some(fs::identity(&signing.file)?))?;
    let bytes = v2::pack(&manifest, &files, &signing.key, &[], limits)?;
    let policy = policy(
        TrustedPublisher {
            publisher_id: manifest.publisher.id.clone(),
            key_id: manifest.publisher.key_id.clone(),
            public_key: signing.key.verifying_key(),
        },
        limits,
    );
    let verified = v2::verify(&bytes, &policy)?;
    let report = json!({"status":"packed-locally", "manifest":verified.manifest(),
        "packageDigest":verified.digests().content, "fileCount":files.len()});
    fs::outside_bundle(&bundle, &destination.directory)?;
    destination.prepare(&bytes)?.publish()?;
    Ok(report)
}

pub(super) fn validate_archive(
    path: &Path,
    publisher: &PublisherFile,
    limits: &Limits,
) -> Result<Option<Value>> {
    let bytes = fs::read(path, limits.max_archive_bytes, false)?;
    let entries = crate::archive::parse(&bytes, limits)?;
    let first = entries
        .first()
        .ok_or_else(|| PackageError::new(ErrorCode::InvalidManifest, "package is empty"))?;
    let value: Value = package_json::read_json(
        first.data,
        limits.max_metadata_bytes,
        limits,
        ErrorCode::InvalidManifest,
        false,
    )?;
    if value["schema"] != v2::APP_SCHEMA_V2 {
        return Ok(None);
    }
    let verified = v2::verify(&bytes, &policy(publisher.trusted_publisher()?, limits))?;
    Ok(Some(
        json!({"status":"verified-against-explicit-publisher-file", "manifest":verified.manifest(),
            "packageDigest":verified.digests().content, "fileCount":entries.len().saturating_sub(CONTROL_ENTRIES + verified.reviews().len())}),
    ))
}
