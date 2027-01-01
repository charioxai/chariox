// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::{
    fs,
    os::unix::{
        fs::{symlink, DirBuilderExt, MetadataExt, PermissionsExt},
        process::CommandExt,
    },
    path::PathBuf,
    process::Command,
};

use chariox_app_package::{
    developer::{self, ManifestOptions},
    ErrorCode, Limits, SUPPORTED_SDK_VERSION,
};
use rand::{rngs::OsRng, RngCore};
use serde_json::Value;

struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!(
                "chariox-package-dev-{}-{:016x}",
                std::process::id(),
                OsRng.next_u64()
            ));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        fs::DirBuilder::new()
            .mode(0o700)
            .create(root.join("keys"))
            .unwrap();
        fs::create_dir_all(root.join("bundle/runtime")).unwrap();
        fs::create_dir_all(root.join("bundle/ui")).unwrap();
        let sentinel =
            serde_json::to_string(&root.join("should-not-run").to_string_lossy()).unwrap();
        fs::write(root.join("bundle/runtime/main.js"), format!("require('node:fs').writeFileSync({sentinel},'executed');throw new Error('never execute while packing');")).unwrap();
        fs::write(
            root.join("bundle/ui/index.html"),
            "<!doctype html><title>Test</title>",
        )
        .unwrap();
        Self { root }
    }
    fn path(&self, path: &str) -> PathBuf {
        self.root.join(path)
    }
    fn keygen(&self) -> developer::PublisherFile {
        developer::keygen(
            "com.example",
            "Developer",
            &self.path("keys/private"),
            &self.path("publisher.json"),
        )
        .unwrap();
        developer::read_publisher(&self.path("publisher.json"), &Limits::default()).unwrap()
    }
    fn manifest(&self) -> chariox_app_package::Manifest {
        let publisher = self.keygen();
        developer::generate_manifest(
            ManifestOptions::new(
                "com.example.test".to_owned(),
                "1.0.0".to_owned(),
                publisher.publisher,
                285,
            ),
            &Limits::default(),
        )
        .unwrap()
    }
    fn cli(&self, arguments: &[&str], status: i32) -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_chariox-app-package"))
            .current_dir(&self.root)
            .args(arguments)
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(status),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(output.stderr.is_empty());
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["ok"], status == 0);
        value
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

#[test]
fn executable_round_trip_needs_no_handwritten_manifest_or_code_execution() {
    let fixture = Fixture::new();
    let generated = fixture.cli(
        &[
            "keygen",
            "--publisher-id",
            "com.example",
            "--publisher-name",
            "Developer",
            "--key-out",
            "keys/private",
            "--trust-out",
            "publisher.json",
        ],
        0,
    );
    assert_eq!(
        generated["result"]["trustStatus"],
        "enrollment-material-only"
    );
    assert!(generated["result"].get("publicKey").is_none());
    assert!(generated["result"].get("seed").is_none());
    let secret = fs::read(fixture.path("keys/private")).unwrap();
    assert_eq!(secret.len(), 32);
    assert_eq!(
        fs::metadata(fixture.path("keys/private")).unwrap().nlink(),
        1
    );
    assert_eq!(
        fs::metadata(fixture.path("keys/private"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let created = fixture.cli(
        &[
            "manifest",
            "--app-id",
            "com.example.test",
            "--version",
            "1.0.0",
            "--publisher",
            "publisher.json",
            "--kernel-protocol",
            "285",
            "--output",
            "app-manifest.json",
            "--network",
            "GET,POST=https://api.example.com",
        ],
        0,
    );
    assert_eq!(created["result"]["manifest"]["schema"], "chariox.app.v2");
    assert_eq!(
        created["result"]["manifest"]["build"]["sdkVersion"],
        "0.1.0"
    );
    assert_eq!(
        created["result"]["manifest"]["capabilities"]["agents"],
        serde_json::json!([])
    );
    fs::write(
        fixture.path("bundle/runtime/app.wasm"),
        v2_components::build(chariox_app_wit::APP_WORLD, false),
    )
    .unwrap();
    let first = fixture.cli(
        &[
            "pack",
            "--bundle",
            "bundle",
            "--manifest",
            "app-manifest.json",
            "--key",
            "keys/private",
            "--output",
            "first.cxapp",
            "--kernel-protocol",
            "285",
        ],
        0,
    );
    let second = fixture.cli(
        &[
            "pack",
            "--bundle",
            "bundle",
            "--manifest",
            "app-manifest.json",
            "--key",
            "keys/private",
            "--output",
            "second.cxapp",
            "--kernel-protocol",
            "285",
        ],
        0,
    );
    assert_eq!(first, second);
    assert_eq!(
        fs::read(fixture.path("first.cxapp")).unwrap(),
        fs::read(fixture.path("second.cxapp")).unwrap()
    );
    let validated = fixture.cli(
        &[
            "validate",
            "first.cxapp",
            "--trust",
            "publisher.json",
            "--kernel-protocol",
            "285",
        ],
        0,
    );
    assert_eq!(
        validated["result"]["status"],
        "verified-against-explicit-publisher-file"
    );
    assert_eq!(validated["result"]["fileCount"], 3);
    assert!(!fixture.path("should-not-run").exists());

    let mut tampered = fs::read(fixture.path("first.cxapp")).unwrap();
    let index = tampered
        .windows(b"<!doctype".len())
        .position(|bytes| bytes == b"<!doctype")
        .unwrap();
    tampered[index] ^= 1;
    fs::write(fixture.path("tampered.cxapp"), tampered).unwrap();
    assert_eq!(
        fixture.cli(
            &[
                "validate",
                "tampered.cxapp",
                "--trust",
                "publisher.json",
                "--kernel-protocol",
                "285"
            ],
            3
        )["error"]["code"],
        "INTEGRITY_MISMATCH"
    );
}

#[test]
fn keygen_sets_exact_private_mode_even_under_restrictive_umask() {
    let fixture = Fixture::new();
    let mut command = Command::new(env!("CARGO_BIN_EXE_chariox-app-package"));
    command.current_dir(&fixture.root).args([
        "keygen",
        "--publisher-id",
        "com.example",
        "--publisher-name",
        "Developer",
        "--key-out",
        "keys/private",
        "--trust-out",
        "publisher.json",
    ]);
    // Change the child only; parallel Rust tests keep their existing umask.
    unsafe {
        command.pre_exec(|| {
            libc::umask(0o777);
            Ok(())
        });
    }
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert_eq!(
        fs::metadata(fixture.path("keys/private"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(fs::read(fixture.path("keys/private")).unwrap().len(), 32);
}

#[test]
fn wrong_key_cannot_pack_or_validate_as_an_enrolled_publisher() {
    let fixture = Fixture::new();
    let manifest = fixture.manifest();
    developer::keygen(
        "com.example",
        "Other",
        &fixture.path("keys/other"),
        &fixture.path("other.json"),
    )
    .unwrap();
    assert_eq!(
        developer::pack_directory(
            &fixture.path("bundle"),
            &manifest,
            &fixture.path("keys/other"),
            &fixture.path("bad.cxapp"),
            285,
            &Limits::default()
        )
        .unwrap_err()
        .code,
        ErrorCode::InvalidDeveloperKey
    );
    assert!(!fixture.path("bad.cxapp").exists());
    developer::pack_directory(
        &fixture.path("bundle"),
        &manifest,
        &fixture.path("keys/private"),
        &fixture.path("good.cxapp"),
        285,
        &Limits::default(),
    )
    .unwrap();
    let other = developer::read_publisher(&fixture.path("other.json"), &Limits::default()).unwrap();
    assert_eq!(
        developer::validate_archive(&fixture.path("good.cxapp"), &other, 285, &Limits::default())
            .unwrap_err()
            .code,
        ErrorCode::UntrustedPublisher
    );
}

#[test]
fn keygen_preserves_existing_files_and_cleans_unpublished_temporary_secrets() {
    let fixture = Fixture::new();
    fs::write(fixture.path("publisher.json"), "preserve enrollment").unwrap();
    assert!(developer::keygen(
        "com.example",
        "Developer",
        &fixture.path("keys/private"),
        &fixture.path("publisher.json")
    )
    .is_err());
    assert!(!fixture.path("keys/private").exists());
    assert_eq!(
        fs::read(fixture.path("publisher.json")).unwrap(),
        b"preserve enrollment"
    );
    assert_eq!(fs::read_dir(fixture.path("keys")).unwrap().count(), 0);
    fs::remove_file(fixture.path("publisher.json")).unwrap();
    assert_eq!(
        developer::keygen(
            "com.example",
            "Developer",
            &fixture.path("keys/private"),
            &fixture.path("keys/./private")
        )
        .unwrap_err()
        .code,
        ErrorCode::InvalidArguments
    );
    assert_eq!(fs::read_dir(fixture.path("keys")).unwrap().count(), 0);
    fixture.keygen();
    let before = fs::read(fixture.path("keys/private")).unwrap();
    assert!(developer::keygen(
        "com.example",
        "Developer",
        &fixture.path("keys/private"),
        &fixture.path("another.json")
    )
    .is_err());
    assert_eq!(fs::read(fixture.path("keys/private")).unwrap(), before);
    assert!(!fixture.path("another.json").exists());
}

#[test]
fn private_key_permissions_and_parent_links_are_rejected() {
    let fixture = Fixture::new();
    let manifest = fixture.manifest();
    fs::set_permissions(
        fixture.path("keys/private"),
        fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    assert_eq!(
        developer::pack_directory(
            &fixture.path("bundle"),
            &manifest,
            &fixture.path("keys/private"),
            &fixture.path("bad.cxapp"),
            285,
            &Limits::default()
        )
        .unwrap_err()
        .code,
        ErrorCode::InvalidDeveloperKey
    );
    fs::set_permissions(
        fixture.path("keys/private"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    symlink(fixture.path("keys"), fixture.path("linked-keys")).unwrap();
    assert_eq!(
        developer::keygen(
            "com.example",
            "Developer",
            &fixture.path("linked-keys/new"),
            &fixture.path("new.json")
        )
        .unwrap_err()
        .code,
        ErrorCode::InvalidPath
    );
    assert!(!fixture.path("keys/new").exists());
    fs::set_permissions(fixture.path("keys"), fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        developer::keygen(
            "com.example",
            "Developer",
            &fixture.path("keys/new"),
            &fixture.path("new.json")
        )
        .unwrap_err()
        .code,
        ErrorCode::InvalidDeveloperKey
    );
}

#[test]
fn bundle_rejects_link_escapes_hardlinks_special_files_and_limits() {
    let fixture = Fixture::new();
    fs::write(fixture.path("outside"), "not in bundle").unwrap();
    let escape = fixture.path("bundle/escape");
    symlink(fixture.path("outside"), &escape).unwrap();
    assert_eq!(
        developer::read_bundle(&fixture.path("bundle"), &Limits::default())
            .unwrap_err()
            .code,
        ErrorCode::InvalidPath
    );
    fs::remove_file(&escape).unwrap();
    symlink(fixture.path("keys"), &escape).unwrap();
    assert_eq!(
        developer::read_bundle(&fixture.path("bundle"), &Limits::default())
            .unwrap_err()
            .code,
        ErrorCode::InvalidPath
    );
    fs::remove_file(&escape).unwrap();
    fs::hard_link(fixture.path("outside"), &escape).unwrap();
    assert_eq!(
        developer::read_bundle(&fixture.path("bundle"), &Limits::default())
            .unwrap_err()
            .code,
        ErrorCode::InvalidPath
    );
    fs::remove_file(&escape).unwrap();
    use std::os::unix::ffi::OsStrExt;
    let fifo = std::ffi::CString::new(escape.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    assert_eq!(
        developer::read_bundle(&fixture.path("bundle"), &Limits::default())
            .unwrap_err()
            .code,
        ErrorCode::InvalidPath
    );
    fs::remove_file(&escape).unwrap();
    let limits = Limits {
        max_entries: 2,
        ..Limits::default()
    };
    assert_eq!(
        developer::read_bundle(&fixture.path("bundle"), &limits)
            .unwrap_err()
            .code,
        ErrorCode::ArchiveLimit
    );
    let limits = Limits {
        max_file_bytes: 8,
        ..Limits::default()
    };
    assert_eq!(
        developer::read_bundle(&fixture.path("bundle"), &limits)
            .unwrap_err()
            .code,
        ErrorCode::ArchiveLimit
    );
    symlink(fixture.path("bundle"), fixture.path("linked-bundle")).unwrap();
    assert_eq!(
        developer::read_bundle(&fixture.path("linked-bundle"), &Limits::default())
            .unwrap_err()
            .code,
        ErrorCode::InvalidPath
    );
}

#[test]
fn output_is_atomic_no_replace_and_cannot_include_its_signing_key() {
    let fixture = Fixture::new();
    let manifest = fixture.manifest();
    let output = fixture.path("keep.cxapp");
    fs::write(&output, "retain previous package").unwrap();
    assert_eq!(
        developer::pack_directory(
            &fixture.path("bundle"),
            &manifest,
            &fixture.path("keys/private"),
            &output,
            285,
            &Limits::default()
        )
        .unwrap_err()
        .code,
        ErrorCode::Io
    );
    assert_eq!(fs::read(&output).unwrap(), b"retain previous package");
    assert_eq!(
        developer::pack_directory(
            &fixture.path("bundle"),
            &manifest,
            &fixture.path("keys/private"),
            &fixture.path("bundle/accidental.cxapp"),
            285,
            &Limits::default()
        )
        .unwrap_err()
        .code,
        ErrorCode::InvalidPath
    );
    assert_eq!(
        developer::pack_directory(
            &fixture.root,
            &manifest,
            &fixture.path("keys/private"),
            &fixture.path("secret.cxapp"),
            285,
            &Limits::default()
        )
        .unwrap_err()
        .code,
        ErrorCode::InvalidPath
    );
    assert!(!fixture.path("bundle/accidental.cxapp").exists());
    assert!(!fixture.path("secret.cxapp").exists());
    assert!(!fs::read_dir(&fixture.root).unwrap().any(|entry| entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with(".cxapp-write-")));
}

#[test]
fn cli_errors_are_stable_json_and_generated_contract_tracks_sdk() {
    let fixture = Fixture::new();
    assert_eq!(
        fixture.cli(&["install", "untrusted.cxapp"], 2)["error"]["code"],
        "INVALID_ARGUMENTS"
    );
    assert_eq!(
        fixture.cli(&["inspect", "missing.cxapp"], 4)["error"]["code"],
        "IO"
    );
    assert_eq!(
        fixture.cli(
            &[
                "validate",
                "x",
                "--trust",
                "a",
                "--trust",
                "b",
                "--kernel-protocol",
                "285"
            ],
            2
        )["error"]["code"],
        "INVALID_ARGUMENTS"
    );
    let sdk: Value = serde_json::from_str(include_str!("../../app-sdk/package.json")).unwrap();
    assert_eq!(sdk["version"], SUPPORTED_SDK_VERSION);
    let manifest = fixture.manifest();
    assert_eq!(
        manifest.app_contract_version,
        chariox_app_package::APP_CONTRACT_VERSION
    );
    assert_eq!(
        manifest.runtime.engine,
        chariox_app_package::RuntimeEngine::Node
    );
    assert!(manifest.capabilities.network.is_empty());
    let manifest_path = fixture.path("duplicate.json");
    fs::write(
        &manifest_path,
        r#"{"schema":"chariox.app.v1","schema":"overwritten"}"#,
    )
    .unwrap();
    assert_eq!(
        developer::read_manifest(&manifest_path, &Limits::default())
            .unwrap_err()
            .code,
        ErrorCode::InvalidManifest
    );
}

#[path = "../src/v2/tests/components.rs"]
mod v2_components;

#[test]
fn cli_packs_and_validates_a_files_view_v2_app() {
    let fixture = Fixture::new();
    let publisher = fixture.keygen();
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v2-files-view");
    let mut manifest: Value =
        serde_json::from_slice(&fs::read(source.join("app.json")).unwrap()).unwrap();
    manifest["publisher"] = serde_json::to_value(&publisher.publisher).unwrap();
    fs::write(
        fixture.path("app.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    fs::write(
        fixture.path("bundle/runtime/app.wasm"),
        v2_components::build(chariox_app_wit::APP_WORLD, false),
    )
    .unwrap();
    fs::create_dir(fixture.path("bundle/schemas")).unwrap();
    for name in ["tools.json", "ui-actions.json"] {
        fs::copy(
            source.join("schemas").join(name),
            fixture.path("bundle/schemas").join(name),
        )
        .unwrap();
    }
    // The App's own logo, which its manifest names.
    fs::copy(
        source.join("ui/icon.svg"),
        fixture.path("bundle/ui/icon.svg"),
    )
    .unwrap();
    let args = [
        "pack",
        "--bundle",
        fixture.path("bundle").to_str().unwrap(),
        "--manifest",
        fixture.path("app.json").to_str().unwrap(),
        "--key",
        fixture.path("keys/private").to_str().unwrap(),
        "--output",
        fixture.path("result.cxapp").to_str().unwrap(),
        "--kernel-protocol",
        "619",
    ]
    .map(str::to_owned);
    let packed = developer::run_cli(&args)
        .expect("v2 reference Apps must use the normal developer pack command");
    assert_eq!(packed["manifest"]["schema"], "chariox.app.v2");
    let mut unsafe_args = args.clone();
    unsafe_args[8] = fixture.path("refused.cxapp").to_str().unwrap().to_owned();
    fs::hard_link(fixture.path("keys/private"), fixture.path("bundle/private")).unwrap();
    assert_eq!(
        developer::run_cli(&unsafe_args).unwrap_err().code,
        ErrorCode::InvalidPath
    );
    assert!(!fixture.path("refused.cxapp").exists());
    fs::remove_file(fixture.path("bundle/private")).unwrap();
    let args = [
        "validate",
        fixture.path("result.cxapp").to_str().unwrap(),
        "--trust",
        fixture.path("publisher.json").to_str().unwrap(),
        "--kernel-protocol",
        "619",
    ]
    .map(str::to_owned);
    let verified =
        developer::run_cli(&args).expect("validate must use the same v2 verifier as install");
    assert_eq!(packed["packageDigest"], verified["packageDigest"]);
}

#[test]
fn cli_packs_and_validates_an_events_accounts_v2_app() {
    let fixture = Fixture::new();
    let publisher = fixture.keygen();
    let source =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v2-events-accounts");
    let mut manifest: Value =
        serde_json::from_slice(&fs::read(source.join("app.json")).unwrap()).unwrap();
    manifest["publisher"] = serde_json::to_value(&publisher.publisher).unwrap();
    fs::write(
        fixture.path("app.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    fs::write(
        fixture.path("bundle/runtime/app.wasm"),
        v2_components::build(chariox_app_wit::APP_WORLD, false),
    )
    .unwrap();
    fs::create_dir(fixture.path("bundle/schemas")).unwrap();
    for name in ["tools.json", "events.json", "ui-actions.json"] {
        fs::copy(
            source.join("schemas").join(name),
            fixture.path("bundle/schemas").join(name),
        )
        .unwrap();
    }
    fs::copy(
        source.join("ui/icon.svg"),
        fixture.path("bundle/ui/icon.svg"),
    )
    .unwrap();
    let packed = developer::run_cli(
        &[
            "pack",
            "--bundle",
            fixture.path("bundle").to_str().unwrap(),
            "--manifest",
            fixture.path("app.json").to_str().unwrap(),
            "--key",
            fixture.path("keys/private").to_str().unwrap(),
            "--output",
            fixture.path("result.cxapp").to_str().unwrap(),
            "--kernel-protocol",
            "619",
        ]
        .map(str::to_owned),
    )
    .expect("v2 events-accounts fixture must use the normal developer pack command");
    assert_eq!(packed["manifest"]["schema"], "chariox.app.v2");
    developer::run_cli(
        &[
            "validate",
            fixture.path("result.cxapp").to_str().unwrap(),
            "--trust",
            fixture.path("publisher.json").to_str().unwrap(),
            "--kernel-protocol",
            "619",
        ]
        .map(str::to_owned),
    )
    .expect("validate must use the same v2 verifier as install");
}

#[test]
fn row_2323_symlinked_temp_ancestor_works_while_links_inside_bundle_stay_refused() {
    let fixture = Fixture::new();
    // Simulate macOS `mktemp -d` under `/var -> /private/var`: the temporary root is a real
    // directory reached through a symlinked ancestor component.
    let real_parent = fixture.path("private-var");
    let link_parent = fixture.path("var-link");
    let real_tmp = real_parent.join("tmp.work");
    let via_link = link_parent.join("tmp.work");
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&real_parent)
        .unwrap();
    fs::DirBuilder::new().mode(0o700).create(&real_tmp).unwrap();
    fs::DirBuilder::new()
        .mode(0o700)
        .create(real_tmp.join("keys"))
        .unwrap();
    fs::create_dir_all(real_tmp.join("bundle/runtime")).unwrap();
    fs::create_dir_all(real_tmp.join("bundle/ui")).unwrap();
    fs::write(
        real_tmp.join("bundle/runtime/main.js"),
        "export default 1;\n",
    )
    .unwrap();
    fs::write(
        real_tmp.join("bundle/ui/index.html"),
        "<!doctype html><title>T</title>",
    )
    .unwrap();
    symlink(&real_parent, &link_parent).unwrap();

    // 1. Keygen, manifest, pack, validate, inspect, and create all work under the linked ancestor.
    let key_path = via_link.join("keys/private");
    let pub_path = via_link.join("publisher.json");
    let manifest_path = via_link.join("app.json");
    let bundle_path = via_link.join("bundle");
    let out_path = via_link.join("app.cxapp");
    let scaffold_path = via_link.join("scaffold-app");

    let keygen_out = developer::run_cli(
        &[
            "keygen",
            "--publisher-id",
            "com.example",
            "--publisher-name",
            "Mac Developer",
            "--key-out",
            key_path.to_str().unwrap(),
            "--trust-out",
            pub_path.to_str().unwrap(),
        ]
        .map(str::to_owned),
    )
    .expect("keygen through symlinked ancestor must succeed");
    assert_eq!(keygen_out["trustStatus"], "enrollment-material-only");

    developer::run_cli(
        &[
            "create",
            scaffold_path.to_str().unwrap(),
            "--app-id",
            "com.example.mac-scaffold",
            "--publisher",
            pub_path.to_str().unwrap(),
            "--kernel-protocol",
            "619",
        ]
        .map(str::to_owned),
    )
    .expect("create through symlinked ancestor must succeed");

    let publisher = developer::read_publisher(&pub_path, &Limits::default()).unwrap();
    let manifest = developer::generate_manifest(
        ManifestOptions::new(
            "com.example.mac-temp".into(),
            "0.1.0".into(),
            publisher.publisher.clone(),
            619,
        ),
        &Limits::default(),
    )
    .unwrap();
    developer::write_manifest(&manifest_path, &manifest, &Limits::default()).unwrap();

    let packed = developer::run_cli(
        &[
            "pack",
            "--bundle",
            bundle_path.to_str().unwrap(),
            "--manifest",
            manifest_path.to_str().unwrap(),
            "--key",
            key_path.to_str().unwrap(),
            "--output",
            out_path.to_str().unwrap(),
            "--kernel-protocol",
            "619",
        ]
        .map(str::to_owned),
    )
    .expect("pack through symlinked ancestor must succeed");
    assert_eq!(packed["status"], "packed-locally");

    let validated = developer::run_cli(
        &[
            "validate",
            out_path.to_str().unwrap(),
            "--trust",
            pub_path.to_str().unwrap(),
            "--kernel-protocol",
            "619",
        ]
        .map(str::to_owned),
    )
    .expect("validate through symlinked ancestor must succeed");
    assert_eq!(validated["packageDigest"], packed["packageDigest"]);

    let inspected = developer::run_cli(&["inspect", out_path.to_str().unwrap()].map(str::to_owned))
        .expect("inspect through symlinked ancestor must succeed");
    assert_eq!(inspected["packageDigest"], packed["packageDigest"]);

    // 2. Output inside bundle via real path while bundle uses linked ancestor stays refused.
    assert_eq!(
        developer::pack_directory(
            &bundle_path,
            &manifest,
            &key_path,
            &real_tmp.join("bundle/inside.cxapp"),
            619,
            &Limits::default(),
        )
        .unwrap_err()
        .code,
        ErrorCode::InvalidPath
    );

    // 3. Parent traversal (`..`) through symlinked ancestor stays refused.
    assert_eq!(
        developer::read_bundle(&via_link.join("../tmp.work/bundle"), &Limits::default(),)
            .unwrap_err()
            .code,
        ErrorCode::InvalidPath
    );

    // 4. Symlinks INSIDE the bundle stay refused even when root has a symlinked ancestor.
    fs::write(real_tmp.join("outside.txt"), "secret").unwrap();
    symlink(
        real_tmp.join("outside.txt"),
        real_tmp.join("bundle/escape.txt"),
    )
    .unwrap();
    assert_eq!(
        developer::pack_directory(
            &bundle_path,
            &manifest,
            &key_path,
            &via_link.join("refused.cxapp"),
            619,
            &Limits::default(),
        )
        .unwrap_err()
        .code,
        ErrorCode::InvalidPath
    );
    assert!(!via_link.join("refused.cxapp").exists());
}

#[test]
fn row_3377_pack_and_validate_io_errors_name_path_and_reason() {
    let fixture = Fixture::new();
    let publisher = fixture.keygen();
    let manifest = developer::generate_manifest(
        ManifestOptions::new(
            "com.example.errors".into(),
            "1.0.0".into(),
            publisher.publisher.clone(),
            285,
        ),
        &Limits::default(),
    )
    .unwrap();
    developer::write_manifest(&fixture.path("app.json"), &manifest, &Limits::default()).unwrap();

    // 1. Bundle missing.
    let err = fixture.cli(
        &[
            "pack",
            "--bundle",
            "missing-bundle",
            "--manifest",
            "app.json",
            "--key",
            "keys/private",
            "--output",
            "out.cxapp",
            "--kernel-protocol",
            "285",
        ],
        4,
    );
    assert_eq!(err["error"]["code"], "IO");
    let msg = err["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("missing-bundle"),
        "expected bundle path: {msg}"
    );
    assert!(msg.contains("not found"), "expected reason: {msg}");

    // 2. Manifest missing.
    let err = fixture.cli(
        &[
            "pack",
            "--bundle",
            "bundle",
            "--manifest",
            "missing-manifest.json",
            "--key",
            "keys/private",
            "--output",
            "out.cxapp",
            "--kernel-protocol",
            "285",
        ],
        4,
    );
    assert_eq!(err["error"]["code"], "IO");
    let msg = err["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("missing-manifest.json"),
        "expected manifest path: {msg}"
    );
    assert!(msg.contains("not found"), "expected reason: {msg}");

    // 3. Signing key missing (path shown, no secret content).
    let err = fixture.cli(
        &[
            "pack",
            "--bundle",
            "bundle",
            "--manifest",
            "app.json",
            "--key",
            "keys/missing-signing.key",
            "--output",
            "out.cxapp",
            "--kernel-protocol",
            "285",
        ],
        4,
    );
    assert_eq!(err["error"]["code"], "IO");
    let msg = err["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("keys/missing-signing.key"),
        "expected key path: {msg}"
    );
    assert!(msg.contains("not found"), "expected reason: {msg}");

    // 4. Output already exists.
    fs::write(fixture.path("existing.cxapp"), b"keep-existing").unwrap();
    let err = fixture.cli(
        &[
            "pack",
            "--bundle",
            "bundle",
            "--manifest",
            "app.json",
            "--key",
            "keys/private",
            "--output",
            "existing.cxapp",
            "--kernel-protocol",
            "285",
        ],
        4,
    );
    assert_eq!(err["error"]["code"], "IO");
    let msg = err["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("existing.cxapp"),
        "expected output path: {msg}"
    );
    assert!(msg.contains("already exists"), "expected reason: {msg}");
    assert_eq!(
        fs::read(fixture.path("existing.cxapp")).unwrap(),
        b"keep-existing"
    );

    // Create a real archive to test validate errors.
    fixture.cli(
        &[
            "pack",
            "--bundle",
            "bundle",
            "--manifest",
            "app.json",
            "--key",
            "keys/private",
            "--output",
            "valid.cxapp",
            "--kernel-protocol",
            "285",
        ],
        0,
    );

    // 5. Trust file missing.
    let err = fixture.cli(
        &[
            "validate",
            "valid.cxapp",
            "--trust",
            "missing-trust.json",
            "--kernel-protocol",
            "285",
        ],
        4,
    );
    assert_eq!(err["error"]["code"], "IO");
    let msg = err["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("missing-trust.json"),
        "expected trust path: {msg}"
    );
    assert!(msg.contains("not found"), "expected reason: {msg}");

    // 6. Archive missing (validate and inspect).
    let err = fixture.cli(
        &[
            "validate",
            "missing-archive.cxapp",
            "--trust",
            "publisher.json",
            "--kernel-protocol",
            "285",
        ],
        4,
    );
    assert_eq!(err["error"]["code"], "IO");
    let msg = err["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("missing-archive.cxapp"),
        "expected archive path: {msg}"
    );
    assert!(msg.contains("not found"), "expected reason: {msg}");

    let err = fixture.cli(&["inspect", "missing-inspect.cxapp"], 4);
    assert_eq!(err["error"]["code"], "IO");
    let msg = err["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("missing-inspect.cxapp"),
        "expected archive path: {msg}"
    );
    assert!(msg.contains("not found"), "expected reason: {msg}");

    // 7. Folder without permission as a normal user (pack and validate).
    // Allow traversal into the temp root and readable fixtures for an unprivileged UID,
    // while locking the target directories to 0o000.
    struct RestorePerms(Vec<PathBuf>);
    impl Drop for RestorePerms {
        fn drop(&mut self) {
            for path in &self.0 {
                let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
            }
        }
    }
    fs::set_permissions(&fixture.root, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(fixture.path("app.json"), fs::Permissions::from_mode(0o644)).unwrap();
    fs::set_permissions(
        fixture.path("publisher.json"),
        fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    fs::set_permissions(
        fixture.path("valid.cxapp"),
        fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    let as_root = unsafe { libc::geteuid() } == 0;
    if as_root {
        let normal_user_bin = fixture.path("chariox-app-package-bin");
        fs::copy(env!("CARGO_BIN_EXE_chariox-app-package"), &normal_user_bin).unwrap();
        fs::set_permissions(&normal_user_bin, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let locked_bundle = fixture.path("locked-bundle");
    let locked_dir = fixture.path("locked-dir");
    fs::create_dir(&locked_bundle).unwrap();
    fs::create_dir(&locked_dir).unwrap();
    fs::write(locked_dir.join("hidden.cxapp"), b"not-readable").unwrap();
    let _restore = RestorePerms(vec![locked_bundle.clone(), locked_dir.clone()]);
    fs::set_permissions(&locked_bundle, fs::Permissions::from_mode(0o000)).unwrap();
    fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o000)).unwrap();

    let run_as_normal_user = |args: &[&str], expected_status: i32| -> Value {
        let mut command = if as_root {
            Command::new("./chariox-app-package-bin")
        } else {
            Command::new(env!("CARGO_BIN_EXE_chariox-app-package"))
        };
        command.current_dir(&fixture.root).args(args);
        if as_root {
            // Drop to nobody (65534) so POSIX permission checks are enforced by the kernel.
            unsafe {
                command.pre_exec(|| {
                    if libc::setgid(65534) != 0 || libc::setuid(65534) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }
        let output = command.output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(expected_status),
            "stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stderr.is_empty());
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["ok"], expected_status == 0);
        value
    };

    // Positive control: the normal user can execute the tool and read readable files.
    let ok = run_as_normal_user(&["inspect", "valid.cxapp"], 0);
    assert_eq!(ok["result"]["status"], "untrusted-claims-only");

    let err = run_as_normal_user(
        &[
            "pack",
            "--bundle",
            "locked-bundle",
            "--manifest",
            "app.json",
            "--key",
            "keys/private",
            "--output",
            "out.cxapp",
            "--kernel-protocol",
            "285",
        ],
        4,
    );
    assert_eq!(err["error"]["code"], "IO");
    let msg = err["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("locked-bundle"),
        "expected locked bundle path: {msg}"
    );
    assert!(msg.contains("no permission"), "expected reason: {msg}");

    let err = run_as_normal_user(
        &[
            "validate",
            "locked-dir/hidden.cxapp",
            "--trust",
            "publisher.json",
            "--kernel-protocol",
            "285",
        ],
        4,
    );
    assert_eq!(err["error"]["code"], "IO");
    let msg = err["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("locked-dir/hidden.cxapp"),
        "expected locked archive path: {msg}"
    );
    assert!(msg.contains("no permission"), "expected reason: {msg}");

    // 8. Nested locked folder inside a bundle and v2 pack error path.
    let v2_manifest = fixture.path("v2-app.json");
    fixture.cli(
        &[
            "manifest",
            "--app-id",
            "com.example.errors.v2",
            "--version",
            "1.0.0",
            "--publisher",
            "publisher.json",
            "--kernel-protocol",
            "285",
            "--output",
            "v2-app.json",
        ],
        0,
    );
    fs::set_permissions(&v2_manifest, fs::Permissions::from_mode(0o644)).unwrap();
    let err = fixture.cli(
        &[
            "pack",
            "--bundle",
            "missing-v2-bundle",
            "--manifest",
            "v2-app.json",
            "--key",
            "keys/private",
            "--output",
            "v2.cxapp",
            "--kernel-protocol",
            "285",
        ],
        4,
    );
    assert_eq!(err["error"]["code"], "IO");
    let msg = err["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("missing-v2-bundle"),
        "expected v2 bundle path: {msg}"
    );
    assert!(msg.contains("not found"), "expected reason: {msg}");
}
