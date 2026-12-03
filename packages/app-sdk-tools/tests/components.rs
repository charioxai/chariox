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

fn collect_bundle_files(root: &std::path::Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(
        base: &std::path::Path,
        current: &std::path::Path,
        out: &mut BTreeMap<String, Vec<u8>>,
    ) {
        for entry in fs::read_dir(current).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if path.is_dir() {
                walk(base, &path, out);
            } else if path.is_file() {
                let rel = path
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }
    let mut files = BTreeMap::new();
    walk(root, root, &mut files);
    files
}

#[test]
fn js_template_bundle_includes_declared_icon_and_passes_signed_node_v2_admission() {
    let key = SigningKey::from_bytes(&[7; 32]);
    let policy = PolicyV2::new(
        BTreeSet::from([RequiredFeature::NodeV8]),
        vec![],
        vec![TrustedPublisher {
            publisher_id: "com.example".into(),
            key_id: "developer-1".into(),
            public_key: key.verifying_key(),
        }],
    );
    let node_source = std::path::Path::new("../app-sdk-js/template");
    let node_manifest: ManifestV2 =
        serde_json::from_slice(&fs::read(node_source.join("app.json")).unwrap()).unwrap();
    let mut node_files = collect_bundle_files(&node_source.join("bundle"));
    assert!(
        node_files.contains_key("ui/icon.svg"),
        "template bundle must include declared icon ui/icon.svg"
    );
    node_files.insert(
        "runtime/index.mjs".into(),
        b"export const handlers = { register() {} };\nexport default handlers;\n".to_vec(),
    );
    let package = pack(&node_manifest, &node_files, &key, &[], &Limits::default()).unwrap();
    let verified = verify(&package, &policy).unwrap();
    assert_eq!(verified.manifest().icon.as_deref(), Some("ui/icon.svg"));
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
    let rust_source = std::path::Path::new("../app-sdk-rust/template");
    let rust_manifest: ManifestV2 =
        serde_json::from_slice(&fs::read(rust_source.join("app.json")).unwrap()).unwrap();
    let mut rust_files = collect_bundle_files(&rust_source.join("bundle"));
    rust_files.insert("runtime/app.wasm".into(), rust_bytes);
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
    let node_source = std::path::Path::new("../app-sdk-js/template");
    let node_manifest: ManifestV2 =
        serde_json::from_slice(&fs::read(node_source.join("app.json")).unwrap()).unwrap();
    let mut node_files = collect_bundle_files(&node_source.join("bundle"));
    node_files.insert("runtime/index.mjs".into(), node_bytes);
    let notices_dir = std::path::Path::new(&directory).join("node-1.mjs.notices");
    if notices_dir.is_dir() {
        for (rel, bytes) in collect_bundle_files(&notices_dir) {
            node_files.insert(format!("runtime/index.mjs.notices/{rel}"), bytes);
        }
    }
    let node_package = pack(&node_manifest, &node_files, &key, &[], &Limits::default()).unwrap();
    verify(&node_package, &policy).unwrap();
    assert!(
        node_package == pack(&node_manifest, &node_files, &key, &[], &Limits::default()).unwrap()
    );
}
