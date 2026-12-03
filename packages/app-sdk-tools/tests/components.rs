use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
};

use chariox_app_package::{v2::*, Limits, TrustedPublisher};
use chariox_app_wit::{check_component, ComponentError};
use ed25519_dalek::SigningKey;
use wit_component::{dummy_module, embed_component_metadata, ComponentEncoder, StringEncoding};
use wit_parser::{LiftLowerAbi, ManglingAndAbi, Resolve};

#[test]
fn forbidden_import_is_a_typed_r1_error_even_through_preparation() {
    let mut resolve = Resolve::default();
    resolve.push_dir("../app-wit/wit").unwrap();
    let package = resolve
        .push_str(
            "misuse.wit",
            r#"
        package chariox:sdk-misuse;
        world misuse {
          import wasi:sockets/tcp@0.2.0;
          export chariox:app/handlers@1.0.0;
        }
    "#,
        )
        .unwrap();
    let world = resolve.select_world(&[package], Some("misuse")).unwrap();
    let mut module = dummy_module(
        &resolve,
        world,
        ManglingAndAbi::Legacy(LiftLowerAbi::AsyncCallback),
    );
    embed_component_metadata(&mut module, &resolve, world, StringEncoding::UTF8, false).unwrap();
    let bytes = ComponentEncoder::default()
        .module(&module)
        .unwrap()
        .validate(true)
        .encode()
        .unwrap();
    assert!(
        matches!(check_component(&bytes, APP_WORLD), Err(ComponentError::ImportNotAllowed { import }) if import.starts_with("wasi:sockets/"))
    );
    let error = chariox_app_sdk_tools::prepare_component(&bytes).unwrap_err();
    assert!(
        matches!(error.downcast_ref::<ComponentError>(), Some(ComponentError::ImportNotAllowed { import }) if import.starts_with("wasi:sockets/"))
    );
}

#[test]
#[ignore = "build both templates with test-components.sh first"]
fn source_templates_are_reproducible_and_pass_signed_package_admission() {
    let directory = std::env::var("CHARIOX_SDK_COMPONENTS").expect("CHARIOX_SDK_COMPONENTS");
    let key = SigningKey::from_bytes(&[7; 32]);
    let policy = PolicyV2::new(
        BTreeSet::from([RequiredFeature::WasmComponent, RequiredFeature::NodeV8]),
        vec![SupportedWorld {
            name: "chariox:app/app".into(),
            major: 1,
            minor: 0,
        }],
        vec![TrustedPublisher {
            publisher_id: "com.example".into(),
            key_id: "developer-1".into(),
            public_key: key.verifying_key(),
        }],
    );

    // Rust WASM component template
    let rust_bytes = fs::read(format!("{directory}/rust-1.wasm")).unwrap();
    let rust_repeated = fs::read(format!("{directory}/rust-2.wasm")).unwrap();
    assert!(
        rust_bytes == rust_repeated,
        "rust template is not reproducible"
    );
    check_component(&rust_bytes, APP_WORLD).unwrap();
    for notice in [
        "wasi-libc-source-notices.txt",
        "llvm-llvm-project-libunwind-LICENSE.TXT",
    ] {
        assert!(
            rust_bytes
                .windows(notice.len())
                .any(|part| part == notice.as_bytes()),
            "rust: missing linked sysroot notice {notice}"
        );
    }
    let rust_source = "../app-sdk-rust/template";
    let rust_manifest: ManifestV2 =
        serde_json::from_slice(&fs::read(format!("{rust_source}/app.json")).unwrap()).unwrap();
    let rust_files = BTreeMap::from([
        ("runtime/app.wasm".into(), rust_bytes),
        (
            "ui/index.html".into(),
            fs::read(format!("{rust_source}/bundle/ui/index.html")).unwrap(),
        ),
        (
            "schemas/tools.json".into(),
            fs::read(format!("{rust_source}/bundle/schemas/tools.json")).unwrap(),
        ),
    ]);
    let rust_package = pack(&rust_manifest, &rust_files, &key, &[], &Limits::default()).unwrap();
    verify(&rust_package, &policy).unwrap();
    assert!(
        rust_package == pack(&rust_manifest, &rust_files, &key, &[], &Limits::default()).unwrap()
    );

    // Node LTS TypeScript template
    let node_bytes = fs::read(format!("{directory}/node-1.mjs")).unwrap();
    let node_repeated = fs::read(format!("{directory}/node-2.mjs")).unwrap();
    assert!(
        node_bytes == node_repeated,
        "node template is not reproducible"
    );
    let node_source = "../app-sdk-js/template";
    let node_manifest: ManifestV2 =
        serde_json::from_slice(&fs::read(format!("{node_source}/app.json")).unwrap()).unwrap();
    let node_files = BTreeMap::from([
        ("runtime/index.mjs".into(), node_bytes),
        (
            "ui/index.html".into(),
            fs::read(format!("{node_source}/bundle/ui/index.html")).unwrap(),
        ),
        (
            "schemas/tools.json".into(),
            fs::read(format!("{node_source}/bundle/schemas/tools.json")).unwrap(),
        ),
    ]);
    let node_package = pack(&node_manifest, &node_files, &key, &[], &Limits::default()).unwrap();
    verify(&node_package, &policy).unwrap();
    assert!(
        node_package == pack(&node_manifest, &node_files, &key, &[], &Limits::default()).unwrap()
    );
}
