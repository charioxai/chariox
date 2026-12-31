use chariox_app_package::{Limits, TrustedPublisher};
use ed25519_dalek::SigningKey;
use serde_json::json;
use std::{collections::BTreeMap, fs, path::Path};
use wit_component::{dummy_module, embed_component_metadata, ComponentEncoder, StringEncoding};
use wit_parser::{LiftLowerAbi, ManglingAndAbi, Resolve};

pub fn archive(signing_byte: u8) -> Vec<u8> {
    archive_as(signing_byte, "com.example.prepared", "1.0.0", "developer-1")
}

pub fn archive_as(signing_byte: u8, app_id: &str, version: &str, key_id: &str) -> Vec<u8> {
    archive_signed(
        signing_byte,
        app_id,
        version,
        json!({"id":"com.example","keyId":key_id,"name":"Developer"}),
        json!({}),
    )
}

/// A package with the publisher block and capabilities its manifest claims, signed by
/// `[signing_byte; 32]` whatever that block says.
pub fn archive_signed(
    signing_byte: u8,
    app_id: &str,
    version: &str,
    publisher: serde_json::Value,
    capabilities: serde_json::Value,
) -> Vec<u8> {
    archive_for_contract(3, signing_byte, app_id, version, publisher, capabilities)
}

/// The same package, built for this version of the App contract.
pub fn archive_for_contract(
    contract: u32,
    signing_byte: u8,
    app_id: &str,
    version: &str,
    publisher: serde_json::Value,
    capabilities: serde_json::Value,
) -> Vec<u8> {
    static COMPONENT: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let component = COMPONENT.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../packages/app-wit");
        let mut resolve = Resolve::default();
        resolve.push_dir(root.join("wit")).unwrap();
        let source = fs::read_to_string(root.join("tests/fixtures/v1.wit")).unwrap();
        let package = resolve.push_str("probe.wit", &source).unwrap();
        let world = resolve.select_world(&[package], Some("probe")).unwrap();
        let mut module = dummy_module(
            &resolve,
            world,
            ManglingAndAbi::Legacy(LiftLowerAbi::AsyncCallback),
        );
        embed_component_metadata(&mut module, &resolve, world, StringEncoding::UTF8, false)
            .unwrap();
        ComponentEncoder::default()
            .module(&module)
            .unwrap()
            .validate(true)
            .encode()
            .unwrap()
    });
    let mut manifest: chariox_app_package::v2::ManifestV2 = serde_json::from_value(json!({
        "schema":"chariox.app.v2", "appId":app_id, "version":version,
        "publisher":publisher,
        "appContractVersion":contract, "resourcePolicy":"chariox.app.resources.v1", "world":chariox_app_package::v2::APP_WORLD,
        "requiredFeatures":["wasm-component"], "runtime":{"engine":"wasm","component":"runtime/app.wasm"},
        "build":{"language":"fixture","toolchain":"wit-component 0.262.0","sdkVersion":"1.0.0"},
        "ui":{"entry":"ui/index.html"}, "capabilities":capabilities
    })).unwrap();
    manifest.required_features = manifest.derive_features();
    chariox_app_package::v2::pack(
        &manifest,
        &BTreeMap::from([
            ("runtime/app.wasm".into(), component.clone()),
            (
                "ui/index.html".into(),
                b"<!doctype html><title>prepared</title>".to_vec(),
            ),
        ]),
        &SigningKey::from_bytes(&[signing_byte; 32]),
        &[],
        &Limits::default(),
    )
    .unwrap()
}

pub fn package() -> (Vec<u8>, TrustedPublisher) {
    (
        archive(27),
        TrustedPublisher {
            publisher_id: "com.example".into(),
            key_id: "developer-1".into(),
            public_key: SigningKey::from_bytes(&[27; 32]).verifying_key(),
        },
    )
}
