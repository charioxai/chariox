// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ed25519_dalek::{Signer as _, SigningKey};
use flate2::write::GzEncoder;
use flate2::Compression;

use super::*;
use crate::local::{ComponentId, ComponentUpdateStatus};
use crate::provider_updates::machine_records::{Applying, InstallRecord, Records};
use crate::provider_updates::{install, ServingKernel};
use crate::test_temp_dir::TestTempDir;

#[derive(Clone)]
struct BinaryHttpServer {
    base: String,
    files: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
}

impl BinaryHttpServer {
    fn start() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let server = Self {
            base: format!("http://{}", listener.local_addr().unwrap()),
            files: Arc::default(),
        };
        let serving = server.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    continue;
                }
                let mut header = String::new();
                while reader.read_line(&mut header).unwrap_or(0) > 2 {
                    header.clear();
                }
                let path = line.split(' ').nth(1).unwrap_or_default().to_string();
                let maybe = serving.files.lock().unwrap().get(&path).cloned();
                match maybe {
                    Some(body) => {
                        let head = format!(
                            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(head.as_bytes());
                        let _ = stream.write_all(&body);
                    }
                    None => {
                        let _ = stream.write_all(
                            b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                        );
                    }
                }
            }
        });
        server
    }

    fn publish(&self, path: &str, bytes: impl Into<Vec<u8>>) {
        self.files.lock().unwrap().insert(path.into(), bytes.into());
    }
}

fn test_signing_key(seed: u8) -> (SigningKey, String) {
    let key = SigningKey::from_bytes(&[seed; 32]);
    let pub_hex = hex_encode(key.verifying_key().as_bytes());
    (key, pub_hex)
}

fn sign_hex(key: &SigningKey, bytes: &[u8]) -> String {
    hex_encode(&key.sign(bytes).to_bytes())
}

fn stub_kernel_script(protocol: u64, handover: u32) -> Vec<u8> {
    format!(
        "#!/bin/sh\nif [ \"$1\" = \"--print-local-daemon-protocol-version\" ]; then printf '{protocol}\\n'; exit 0; fi\nif [ \"$1\" = \"--handover-format\" ]; then printf '{handover}\\n'; exit 0; fi\nexit 0\n"
    )
    .into_bytes()
}

struct SignedBundle {
    manifest_bytes: Vec<u8>,
    manifest_sha: String,
    sig_hex: String,
    archive_bytes: Vec<u8>,
    archive_sha: String,
}

fn build_signed_bundle(
    version: &str,
    platform: &str,
    kernel_bytes: &[u8],
    key: &SigningKey,
    extra_unsigned_file: Option<(&str, &[u8])>,
    inject_symlink: bool,
) -> SignedBundle {
    build_signed_bundle_with(
        version,
        platform,
        kernel_bytes,
        key,
        extra_unsigned_file,
        inject_symlink,
        &[],
    )
}

fn build_signed_bundle_with(
    version: &str,
    platform: &str,
    kernel_bytes: &[u8],
    key: &SigningKey,
    extra_unsigned_file: Option<(&str, &[u8])>,
    inject_symlink: bool,
    more_files: &[String],
) -> SignedBundle {
    let cli_bytes = b"#!/bin/sh\nexit 0\n";
    let setup_bytes = b"#!/bin/sh\nexit 0\n";
    let mut manifest_json = serde_json::json!({
        "schema": BUNDLE_SCHEMA,
        "version": version,
        "platform": platform,
        "sourceCommit": "a".repeat(40),
        "sourceTree": "b".repeat(40),
        "files": [
            { "path": "bin/chariox", "size": cli_bytes.len(), "sha256": sha256_hex(cli_bytes), "mode": "0755" },
            { "path": "bin/chariox-kernel", "size": kernel_bytes.len(), "sha256": sha256_hex(kernel_bytes), "mode": "0755" },
            { "path": "bin/chariox-setup", "size": setup_bytes.len(), "sha256": sha256_hex(setup_bytes), "mode": "0755" },
        ]
    });
    let files = manifest_json["files"].as_array_mut().unwrap();
    for path in more_files {
        files.push(serde_json::json!({ "path": path, "size": path.len(), "sha256": sha256_hex(path.as_bytes()), "mode": "0644" }));
    }
    let manifest_bytes = serde_json::to_vec_pretty(&manifest_json).unwrap();
    let manifest_sha = sha256_hex(&manifest_bytes);
    let sig_hex = sign_hex(key, &manifest_bytes);

    let top = format!("chariox-{version}-{platform}");
    let mut tar_gz = Vec::new();
    {
        let enc = GzEncoder::new(&mut tar_gz, Compression::default());
        let mut tar = tar::Builder::new(enc);
        let add_file = |tar: &mut tar::Builder<_>, rel: &str, data: &[u8]| {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, format!("{top}/{rel}"), data)
                .unwrap();
        };
        add_file(&mut tar, "bin/chariox", cli_bytes);
        add_file(&mut tar, "bin/chariox-kernel", kernel_bytes);
        add_file(&mut tar, "bin/chariox-setup", setup_bytes);
        for path in more_files {
            add_file(&mut tar, path, path.as_bytes());
        }
        if let Some((rel, data)) = extra_unsigned_file {
            add_file(&mut tar, rel, data);
        }
        if inject_symlink {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            header.set_mode(0o777);
            tar.append_link(&mut header, format!("{top}/bin/evil"), "/etc/passwd")
                .unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap();
    }
    let archive_sha = sha256_hex(&tar_gz);
    SignedBundle {
        manifest_bytes,
        manifest_sha,
        sig_hex,
        archive_bytes: tar_gz,
        archive_sha,
    }
}

fn create_setup_install(
    parent: &Path,
    install_id: &str,
    version: &str,
    platform: &str,
    key: &SigningKey,
    pub_hex: &str,
) -> (PathBuf, PathBuf, String) {
    let root = parent.join(install_id);
    let kernel_bytes = stub_kernel_script(1037, crate::hot_reload::HANDOVER_FORMAT);
    let bundle = build_signed_bundle(version, platform, &kernel_bytes, key, None, false);
    let rel_dir = root.join("releases").join(&bundle.manifest_sha);
    fs::create_dir_all(rel_dir.join("bin")).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(root.join("releases"), fs::Permissions::from_mode(0o700)).unwrap();

    let kernel_exe = rel_dir.join("bin/chariox-kernel");
    fs::write(&kernel_exe, &kernel_bytes).unwrap();
    fs::set_permissions(&kernel_exe, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(rel_dir.join("manifest.json"), &bundle.manifest_bytes).unwrap();
    fs::write(rel_dir.join("manifest.sig"), &bundle.sig_hex).unwrap();

    fs::write(root.join("release-public-pin"), pub_hex).unwrap();
    fs::set_permissions(
        root.join("release-public-pin"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    fs::write(root.join("builder-public-pin"), pub_hex).unwrap();
    fs::set_permissions(
        root.join("builder-public-pin"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    std::os::unix::fs::symlink(
        format!("releases/{}", bundle.manifest_sha),
        root.join("current"),
    )
    .unwrap();

    let marker = serde_json::json!({
        "format": INSTALL_FORMAT,
        "installId": install_id,
        "service": format!("chariox-kernel-{install_id}.service"),
        "port": 44123,
        "releaseDigest": format!("sha256:{}", bundle.manifest_sha),
        "sourceCommit": "a".repeat(40),
        "sourceTree": "b".repeat(40),
    });
    fs::write(
        root.join("install.json"),
        serde_json::to_vec(&marker).unwrap(),
    )
    .unwrap();
    fs::set_permissions(root.join("install.json"), fs::Permissions::from_mode(0o600)).unwrap();
    (root, kernel_exe, bundle.manifest_sha)
}

fn publish_feed(
    server: &BinaryHttpServer,
    version: &str,
    platform: &str,
    bundle: &SignedBundle,
    key: &SigningKey,
) {
    let prefix = format!("v{version}/chariox-{version}-{platform}");
    server.publish(&format!("/{prefix}.tar.gz"), bundle.archive_bytes.clone());
    server.publish(
        &format!("/{prefix}.manifest.json"),
        bundle.manifest_bytes.clone(),
    );
    server.publish(
        &format!("/{prefix}.manifest.sig"),
        bundle.sig_hex.as_bytes().to_vec(),
    );
    let feed = serde_json::json!({
        "schema": FEED_SCHEMA,
        "version": version,
        "publishedAt": "2026-12-11T15:00:00Z",
        "releaseBase": server.base,
        "platforms": {
            platform: {
                "archive": format!("{prefix}.tar.gz"),
                "archiveSha256": bundle.archive_sha,
                "archiveSize": bundle.archive_bytes.len(),
                "manifest": format!("{prefix}.manifest.json"),
                "manifestSha256": bundle.manifest_sha,
                "signature": format!("{prefix}.manifest.sig"),
            }
        }
    });
    let feed_bytes = serde_json::to_vec_pretty(&feed).unwrap();
    let feed_sig = sign_hex(key, &feed_bytes);
    server.publish("/latest.json", feed_bytes);
    server.publish("/latest.sig", feed_sig.into_bytes());
}

#[test]
fn c1042_2_setup_detection_supports_linux_x64_arm64_and_macos_while_non_setup_stays_unknown() {
    let temp = TestTempDir::new("chariox-setup-detect");
    let parent = temp.path().join("machines");
    fs::create_dir_all(&parent).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    let (key, pub_hex) = test_signing_key(7);

    for platform in ["linux-x64", "linux-arm64", "darwin-arm64"] {
        let id = format!("local-{platform}");
        let (root, exe, _) = create_setup_install(&parent, &id, "0.18.0", platform, &key, &pub_hex);
        let detected = detect_setup_install_for_platform(&exe, platform).expect("Setup detected");
        assert_eq!(detected.0.root, root);
        assert_eq!(detected.0.install_id, id);
        assert_eq!(detected.0.public_key_hex, pub_hex);
        assert_eq!(detected.0.platform, platform);
        assert_eq!(detected.1.as_deref(), Some("0.18.0"));
    }

    // Plain binary outside a Setup layout stays Ownership::Unknown.
    let plain = temp.path().join("chariox-kernel");
    fs::write(&plain, b"#!/bin/sh\nexit 0\n").unwrap();
    let non_setup = install::chariox_install_from(&plain);
    assert_eq!(non_setup.ownership, install::Ownership::Unknown);
}

#[test]
fn c1042_1_and_c1042_2_signed_feed_verifies_signature_and_platform() {
    let temp = TestTempDir::new("chariox-feed-verify");
    let parent = temp.path().join("machines");
    fs::create_dir_all(&parent).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    let (key, pub_hex) = test_signing_key(11);
    let (wrong_key, _) = test_signing_key(22);

    let (_, exe, _) =
        create_setup_install(&parent, "phone", "0.18.0", "linux-arm64", &key, &pub_hex);
    let (setup, _) = detect_setup_install_for_platform(&exe, "linux-arm64").unwrap();
    let server = BinaryHttpServer::start();
    let feed_url = format!("{}/latest.json", server.base);

    let bundle = build_signed_bundle(
        "0.19.0",
        "linux-arm64",
        &stub_kernel_script(1037, crate::hot_reload::HANDOVER_FORMAT),
        &key,
        None,
        false,
    );
    publish_feed(&server, "0.19.0", "linux-arm64", &bundle, &key);
    assert_eq!(latest_release(&feed_url, &setup).unwrap(), "0.19.0");

    // Feed built only for linux-x64 must NOT offer an update to linux-arm64.
    let x64_bundle = build_signed_bundle(
        "0.19.0",
        "linux-x64",
        &stub_kernel_script(1037, crate::hot_reload::HANDOVER_FORMAT),
        &key,
        None,
        false,
    );
    publish_feed(&server, "0.19.0", "linux-x64", &x64_bundle, &key);
    let missing_platform = latest_release(&feed_url, &setup).unwrap_err();
    assert!(
        missing_platform.contains("linux-arm64"),
        "{missing_platform}"
    );

    // Wrong signing key is refused.
    publish_feed(&server, "0.19.0", "linux-arm64", &bundle, &wrong_key);
    let bad_sig = latest_release(&feed_url, &setup).unwrap_err();
    assert!(bad_sig.contains("signature"), "{bad_sig}");

    // Tampered feed JSON after signing is refused.
    publish_feed(&server, "0.19.0", "linux-arm64", &bundle, &key);
    let orig = server
        .files
        .lock()
        .unwrap()
        .get("/latest.json")
        .unwrap()
        .clone();
    let tampered = String::from_utf8(orig).unwrap().replace("0.19.0", "0.20.0");
    server.publish("/latest.json", tampered.into_bytes());
    let tampered_err = latest_release(&feed_url, &setup).unwrap_err();
    assert!(tampered_err.contains("signature"), "{tampered_err}");
}

#[test]
fn c1042_3_stage_activate_rollback_and_security_refusals() {
    let temp = TestTempDir::new("chariox-stage-activate");
    let parent = temp.path().join("machines");
    fs::create_dir_all(&parent).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    let (key, pub_hex) = test_signing_key(33);
    let platform = current_platform().unwrap_or("linux-x64");

    let (root, exe, old_sha) =
        create_setup_install(&parent, "local", "0.18.0", platform, &key, &pub_hex);
    let (setup, _) = detect_setup_install_for_platform(&exe, platform).unwrap();
    let server = BinaryHttpServer::start();
    let feed_url = format!("{}/latest.json", server.base);
    let old_marker_bytes = fs::read(root.join("install.json")).unwrap();

    // 1. Refuse archive with symlink entry before touching `current`.
    let symlink_bundle = build_signed_bundle(
        "0.19.0",
        platform,
        &stub_kernel_script(1037, crate::hot_reload::HANDOVER_FORMAT),
        &key,
        None,
        true,
    );
    publish_feed(&server, "0.19.0", platform, &symlink_bundle, &key);
    let sym_err = stage_and_activate(&feed_url, &setup, "0.19.0").unwrap_err();
    assert!(sym_err.contains("non-regular"), "{sym_err}");
    assert_eq!(
        fs::read_link(root.join("current")).unwrap(),
        PathBuf::from(format!("releases/{old_sha}"))
    );

    // 2. Refuse archive with extra unsigned file.
    let extra_bundle = build_signed_bundle(
        "0.19.0",
        platform,
        &stub_kernel_script(1037, crate::hot_reload::HANDOVER_FORMAT),
        &key,
        Some(("bin/unsigned-extra", b"evil")),
        false,
    );
    publish_feed(&server, "0.19.0", platform, &extra_bundle, &key);
    let extra_err = stage_and_activate(&feed_url, &setup, "0.19.0").unwrap_err();
    assert!(extra_err.contains("unsigned file"), "{extra_err}");

    // 3. Refuse incompatible handover format BEFORE flipping `current`.
    let bad_handover = build_signed_bundle(
        "0.19.0",
        platform,
        &stub_kernel_script(1037, crate::hot_reload::HANDOVER_FORMAT + 99),
        &key,
        None,
        false,
    );
    publish_feed(&server, "0.19.0", platform, &bad_handover, &key);
    let handover_err = stage_and_activate(&feed_url, &setup, "0.19.0").unwrap_err();
    assert!(handover_err.contains("handover format"), "{handover_err}");
    assert_eq!(
        fs::read_link(root.join("current")).unwrap(),
        PathBuf::from(format!("releases/{old_sha}"))
    );

    // 4. Valid signed bundle stages, activates atomically, and preserves Setup's exact 5-entry root.
    let good_bundle = build_signed_bundle(
        "0.19.0",
        platform,
        &stub_kernel_script(1037, crate::hot_reload::HANDOVER_FORMAT),
        &key,
        None,
        false,
    );
    publish_feed(&server, "0.19.0", platform, &good_bundle, &key);
    let activated = stage_and_activate(&feed_url, &setup, "0.19.0").unwrap();
    assert_eq!(
        fs::read_link(root.join("current")).unwrap(),
        PathBuf::from(format!("releases/{}", good_bundle.manifest_sha))
    );
    let mut root_entries: Vec<String> = fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    root_entries.sort();
    assert_eq!(
        root_entries,
        vec![
            "builder-public-pin",
            "current",
            "install.json",
            "release-public-pin",
            "releases",
        ]
    );
    let parent_entries: Vec<String> = fs::read_dir(&parent)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        parent_entries,
        vec!["local"],
        "lock and scratch dirs cleaned before exec"
    );
    let new_marker: InstallMarker =
        serde_json::from_slice(&fs::read(root.join("install.json")).unwrap()).unwrap();
    assert_eq!(
        new_marker.release_digest,
        format!("sha256:{}", good_bundle.manifest_sha)
    );

    // 5. Rollback restores previous `current` and exact `install.json`.
    rollback(&activated).unwrap();
    assert_eq!(
        fs::read_link(root.join("current")).unwrap(),
        PathBuf::from(format!("releases/{old_sha}"))
    );
    assert_eq!(
        fs::read(root.join("install.json")).unwrap(),
        old_marker_bytes
    );
}

/// v0.1.0 shipped 5,782 files and a manifest of 1,429,196 bytes, more than its own kernel accepted.
#[test]
fn row_2306_a_release_bigger_than_v0_1_0_installs() {
    let temp = TestTempDir::new("chariox-real-size");
    let parent = temp.path().join("machines");
    fs::create_dir_all(&parent).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    let (key, pub_hex) = test_signing_key(33);
    let platform = current_platform().unwrap_or("linux-x64");
    let (root, exe, _) = create_setup_install(&parent, "local", "0.18.0", platform, &key, &pub_hex);
    let (setup, _) = detect_setup_install_for_platform(&exe, platform).unwrap();
    let server = BinaryHttpServer::start();

    let files: Vec<String> = (0..6_500)
        .map(|index| {
            format!("share/chariox/slice-build-context/apps/kernel/src/runtime/state/{index}.rs")
        })
        .collect();
    let bundle = build_signed_bundle_with(
        "0.19.0",
        platform,
        &stub_kernel_script(1037, crate::hot_reload::HANDOVER_FORMAT),
        &key,
        None,
        false,
        &files,
    );
    assert!(bundle.manifest_bytes.len() > 1_429_196);
    publish_feed(&server, "0.19.0", platform, &bundle, &key);

    stage_and_activate(&format!("{}/latest.json", server.base), &setup, "0.19.0").unwrap();
    assert_eq!(
        fs::read_link(root.join("current")).unwrap(),
        PathBuf::from(format!("releases/{}", bundle.manifest_sha))
    );
    assert!(root.join("current").join(&files[6_499]).is_file());
}

/// Staging numbers its releases `0.1.1-staging.1`; its machines take the same way as everyone's.
#[test]
fn row_2317_a_staging_machine_updates_to_the_next_staging_release() {
    let temp = TestTempDir::new("chariox-staging-number");
    let parent = temp.path().join("machines");
    fs::create_dir_all(&parent).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    let (key, pub_hex) = test_signing_key(34);
    let platform = current_platform().unwrap_or("linux-x64");
    let (old, new) = ("0.1.0-staging.16", "0.1.1-staging.1");
    let (root, exe, _) = create_setup_install(&parent, "local", old, platform, &key, &pub_hex);
    let (setup, installed) = detect_setup_install_for_platform(&exe, platform).unwrap();
    assert_eq!(installed.as_deref(), Some(old));
    let server = BinaryHttpServer::start();
    let bundle = build_signed_bundle(
        new,
        platform,
        &stub_kernel_script(1037, crate::hot_reload::HANDOVER_FORMAT),
        &key,
        None,
        false,
    );
    publish_feed(&server, new, platform, &bundle, &key);
    let feed_url = format!("{}/latest.json", server.base);

    let latest = latest_release(&feed_url, &setup).unwrap();
    assert!(crate::provider_updates::newer(&latest, old));
    stage_and_activate(&feed_url, &setup, &latest).unwrap();
    assert_eq!(
        fs::read_link(root.join("current")).unwrap(),
        PathBuf::from(format!("releases/{}", bundle.manifest_sha))
    );
}

#[test]
fn c1042_3_post_exec_serve_settles_applying_immediately_when_target_version_runs() {
    let temp = TestTempDir::new("chariox-settle");
    let kernel = ServingKernel::new(temp.path(), "machine-settle", "kernel-1");
    let install = install::Install {
        component: ComponentId::Chariox,
        root: temp.path().to_path_buf(),
        executable: temp.path().join("chariox-kernel"),
        ownership: install::Ownership::Unknown,
        installed_version: Some("0.19.0".into()),
    };
    let id = kernel.install_id(&install);
    let mut records = Records::new();
    let mut record = InstallRecord::new(ComponentId::Chariox);
    record.installed_version = Some("0.18.0".into());
    record.latest_version = Some("0.19.0".into());
    record.applying = Some(Applying {
        version: "0.19.0".into(),
        kernel_id: "kernel-1".into(),
        started_at_ms: crate::session::unix_epoch_ms(),
    });
    records.insert(id.clone(), record);

    let served = [crate::provider_updates::Served {
        id: id.clone(),
        install,
    }];
    kernel.serve(&mut records, &served);
    let settled = records.get(&id).unwrap();
    assert_eq!(
        settled.applying, None,
        "applying clears as soon as 0.19.0 starts"
    );
    assert_eq!(settled.failure, None);
    let entry = kernel.entry(&served[0], settled);
    assert_eq!(entry.status, ComponentUpdateStatus::Current);
    assert_eq!(entry.installed_version.as_deref(), Some("0.19.0"));
}

#[test]
fn row_2344_self_update_prepares_opencode_2_only_when_missing_or_old() {
    // The sandbox caches tool paths for the life of its process. These belong to this fixture.
    crate::test_support::isolated_env_test!();
    let temp = TestTempDir::new("chariox-row2344-prepare-opencode");
    let home = temp.path().join("home");
    let old_bin_dir = home.join(".opencode/bin");
    fs::create_dir_all(&old_bin_dir).unwrap();
    let old_opencode = old_bin_dir.join("opencode");
    fs::write(&old_opencode, "#!/bin/sh\nprintf '1.19.0\\n'\n").unwrap();
    fs::set_permissions(&old_opencode, fs::Permissions::from_mode(0o755)).unwrap();

    let calls_file = temp.path().join("prepare-calls.txt");
    let setup_script = format!(
        "#!/bin/sh\nset -e\nif [ \"$1\" = \"--prepare-opencode\" ]; then\n  printf 'called\\n' >> \"{}\"\n  /bin/mkdir -p \"$HOME/.local/share/chariox/providers/opencode/package/bin\"\n  printf '#!/bin/sh\\nprintf \"opencode v2.6.7\\\\n\"\\n' > \"$HOME/.local/share/chariox/providers/opencode/package/bin/opencode\"\n  /bin/chmod 0755 \"$HOME/.local/share/chariox/providers/opencode/package/bin/opencode\"\nfi\nexit 0\n",
        calls_file.display()
    );
    let setup_bin = temp.path().join("chariox-setup");
    fs::write(&setup_bin, setup_script).unwrap();
    fs::set_permissions(&setup_bin, fs::Permissions::from_mode(0o755)).unwrap();

    let sandbox_bin = temp.path().join("sandbox-bin");
    fs::create_dir_all(&sandbox_bin).unwrap();
    #[cfg(target_os = "linux")]
    crate::test_support::link_provider_sandbox_tools(&sandbox_bin);
    std::env::set_var("HOME", &home);
    std::env::set_var("PATH", &sandbox_bin);
    std::env::set_var("CHARIOX_OPENCODE_BIN", &old_opencode);

    // 1. With CHARIOX_OPENCODE_BIN pointing to 1.19.0, self-update invokes --prepare-opencode
    //    and the kernel then resolves Chariox's managed OpenCode 2 without touching 1.19.0.
    prepare_managed_opencode_if_needed(&setup_bin);
    assert_eq!(fs::read_to_string(&calls_file).unwrap(), "called\n");
    let managed = home.join(".local/share/chariox/providers/opencode/package/bin/opencode");
    assert!(
        managed.is_file(),
        "staged Setup must install managed OpenCode 2"
    );
    assert_eq!(
        crate::provider::peek_opencode_executable_unlocked(),
        Some(managed)
    );
    assert_eq!(
        fs::read_to_string(&old_opencode).unwrap(),
        "#!/bin/sh\nprintf '1.19.0\\n'\n"
    );

    // 2. Once managed OpenCode 2 is present (or any OpenCode 2 is resolved), self-update skips it.
    prepare_managed_opencode_if_needed(&setup_bin);
    assert_eq!(fs::read_to_string(&calls_file).unwrap(), "called\n");
}

#[test]
fn row3136_verified_installed_setup_opens_signed_binary_and_refuses_replaced_or_unverified_files() {
    let temp = TestTempDir::new("chariox-r3136-verified-setup");
    let parent = temp.path().join("machines");
    fs::create_dir_all(&parent).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    let (key, pub_hex) = test_signing_key(31);

    for platform in ["linux-x64", "darwin-arm64"] {
        let id = format!("local-{platform}");
        let (_, exe, _) = create_setup_install(&parent, &id, "0.19.0", platform, &key, &pub_hex);
        // Missing bin/chariox-setup must be refused cleanly.
        assert!(
            open_verified_installed_setup_for_platform(&exe, platform).is_err(),
            "missing bin/chariox-setup must be refused"
        );
        // Install the exact signed bin/chariox-setup bytes listed in manifest.json.
        let setup_path = fs::canonicalize(&exe)
            .unwrap()
            .parent()
            .unwrap()
            .join("chariox-setup");
        fs::write(&setup_path, b"#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&setup_path, fs::Permissions::from_mode(0o755)).unwrap();

        let verified = open_verified_installed_setup_for_platform(&exe, platform)
            .expect("signed installed bin/chariox-setup must open and verify");
        assert!(verified.path.ends_with("bin/chariox-setup"));
        assert!(is_sha256_hex(&verified.sha256));
        assert!(verified.size > 0);
        // The returned File is already rewound and readable from the exact open descriptor.
        let mut content = Vec::new();
        let mut file = verified.file;
        file.read_to_end(&mut content).unwrap();
        assert_eq!(content.len() as u64, verified.size);
        assert_eq!(sha256_hex(&content), verified.sha256);

        // Red test: replacing bin/chariox-setup (even with same byte length) must be refused.
        let mut tampered = vec![b'X'; verified.size as usize];
        if tampered == content {
            tampered[0] = b'Y';
        }
        fs::write(&verified.path, &tampered).unwrap();
        let err = open_verified_installed_setup_for_platform(&exe, platform)
            .err()
            .expect("replaced bin/chariox-setup must be refused");
        assert!(
            err.contains("modified") || err.contains("signed release"),
            "unexpected refusal for replaced file: {err}"
        );

        // Replacing bin/chariox-setup with a symlink must also be refused (O_NOFOLLOW).
        let decoy = temp.path().join(format!("decoy-{platform}"));
        fs::write(&decoy, &content).unwrap();
        fs::remove_file(&verified.path).unwrap();
        std::os::unix::fs::symlink(&decoy, &verified.path).unwrap();
        assert!(
            open_verified_installed_setup_for_platform(&exe, platform).is_err(),
            "symlinked bin/chariox-setup must be refused"
        );
    }

    // Tampered manifest.sig must be refused.
    let (_, exe_sig, _) =
        create_setup_install(&parent, "bad-sig", "0.19.0", "linux-x64", &key, &pub_hex);
    let sig_path = fs::canonicalize(&exe_sig)
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("manifest.sig");
    fs::write(&sig_path, "00".repeat(64)).unwrap();
    assert!(
        open_verified_installed_setup_for_platform(&exe_sig, "linux-x64").is_err(),
        "invalid manifest.sig must be refused"
    );

    // Non-Setup binary (no signed release layout, even if ~/.local/bin/chariox-setup exists) is refused.
    let standalone_kernel = temp.path().join("chariox-kernel");
    fs::write(&standalone_kernel, b"#!/bin/sh\nexit 0\n").unwrap();
    assert!(
        open_verified_installed_setup_for_platform(&standalone_kernel, "linux-x64").is_err(),
        "unverified binary outside Setup release layout must be refused"
    );
}
