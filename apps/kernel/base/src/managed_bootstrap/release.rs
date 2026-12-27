use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use base64::Engine;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::error::DaemonError;

const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
const MAX_KEY_BYTES: u64 = 1024;
const MAX_SIGNATURE_BYTES: u64 = 1024;
const MAX_ATTESTATION_BYTES: u64 = 16 * 1024;
const MAX_SERVICE_UNIT_BYTES: u64 = 32 * 1024;
const MANAGED_BOOTSTRAP_PATH: &str = "/usr/local/bin/chariox-managed-bootstrap";
const MANAGED_BOOTSTRAP_SERVICE_PATH: &str =
    "/etc/systemd/system/chariox-managed-bootstrap.service";
const RETIRED_SERVICE_NAMES: &[&str] = &[
    "chariox-disposable-worker-bootstrap.service",
    "chariox-kernel.service",
    "chariox-relay.service",
];
const BUILD_ATTESTATION_PATH: &str = "/usr/lib/chariox/build-attestation.json";
const BUILD_ATTESTATION_SIGNATURE_PATH: &str = "/usr/lib/chariox/build-attestation.sig";
const BUILDER_PUBLIC_KEY_PATH: &str = "/usr/lib/chariox/builder-public-key";
const BUILTIN_APPS_ARTIFACT_NAME: &str = "chariox-builtin-apps";
const BUILTIN_APPS_PATH: &str = "/usr/local/share/chariox/apps";
const AGENT_TRIGGER_GATEWAY_ARTIFACT_NAME: &str = "chariox-agent-trigger-gateway";
const BOOT_AGENT_TRIGGER_GATEWAY_ARTIFACT_NAME: &str = "chariox-agent-trigger-gateway.tar.gz";
const AGENT_TRIGGER_GATEWAY_PATH: &str = "/usr/local/share/chariox/agent-trigger-gateway";
const MAX_GATEWAY_FILES: usize = 2048;
/// The built-in Apps of a managed machine, which its boot release lists file by file: exactly
/// these, in this order (`deploy/runtime-release/boot-release.mjs` holds the same list).
const BOOT_BUILTIN_APP_ARTIFACT_NAMES: [&str; 4] = [
    "com.chariox.calendar.chariox-app",
    "com.chariox.calendar.publisher.json",
    "com.chariox.mail.chariox-app",
    "com.chariox.mail.publisher.json",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedRelease {
    pub digest: String,
    pub kernel_binary: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedReleaseEvidence {
    pub digest: String,
    pub source_commit: String,
    pub source_tree: String,
    /// Read only by the Linux resource telemetry's release evidence.
    #[cfg(any(target_os = "linux", any(test, feature = "test-support")))]
    pub target: String,
    pub active_release_path: PathBuf,
    pub manifest_signature_verified: bool,
    pub manifest_digest_verified: bool,
    pub kernel_artifact_verified: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReleaseManifest {
    schema_version: u32,
    source_commit: Option<String>,
    source_tree: Option<String>,
    artifacts: Vec<ReleaseArtifact>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReleaseArtifact {
    name: String,
    path: PathBuf,
    sha256: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BuildAttestation {
    schema_version: u32,
    source_commit: String,
    source_tree: String,
    target: String,
    artifacts: Vec<BuildArtifact>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BuildArtifact {
    name: String,
    sha256: String,
}

pub fn verify_release(
    manifest_path: &Path,
    signature_path: &Path,
    public_key_path: &Path,
    expected_digest: &str,
    expected_kernel_binary: &Path,
) -> Result<VerifiedRelease, DaemonError> {
    verify_release_with_kernel_manifest_path(
        manifest_path,
        signature_path,
        public_key_path,
        expected_digest,
        expected_kernel_binary,
        expected_kernel_binary,
    )
}

fn verify_release_with_kernel_manifest_path(
    manifest_path: &Path,
    signature_path: &Path,
    public_key_path: &Path,
    expected_digest: &str,
    expected_kernel_binary: &Path,
    expected_kernel_manifest_path: &Path,
) -> Result<VerifiedRelease, DaemonError> {
    let resolved = resolve_release_paths(
        manifest_path,
        signature_path,
        public_key_path,
        expected_kernel_binary,
        expected_digest,
    )?;
    let manifest_bytes =
        read_bounded_regular_file(&resolved.manifest, MAX_MANIFEST_BYTES, "release manifest")?;
    let actual_digest = format!("sha256:{:x}", Sha256::digest(&manifest_bytes));
    if actual_digest != expected_digest {
        return Err(release_error(
            "release manifest digest does not match the managed environment",
        ));
    }
    let key_bytes =
        read_bounded_regular_file(&resolved.public_key, MAX_KEY_BYTES, "release public key")?;
    let signature_bytes = read_bounded_regular_file(
        &resolved.signature,
        MAX_SIGNATURE_BYTES,
        "release signature",
    )?;
    let verifying_key = decode_verifying_key(&key_bytes)?;
    let signature = decode_signature(&signature_bytes)?;
    verifying_key
        .verify(&manifest_bytes, &signature)
        .map_err(|_| release_error("release manifest signature is invalid"))?;

    let manifest: ReleaseManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|_| release_error("release manifest is invalid"))?;
    if manifest.artifacts.is_empty() || manifest.artifacts.len() > 32 {
        return Err(release_error("release manifest schema is unsupported"));
    }
    match manifest.schema_version {
        1 if manifest.source_commit.is_none() && manifest.source_tree.is_none() => {}
        2 if manifest
            .source_commit
            .as_deref()
            .is_some_and(is_git_object_id)
            && manifest
                .source_tree
                .as_deref()
                .is_some_and(is_git_object_id) => {}
        1..=3 => {
            return Err(release_error("release manifest source identity is invalid"));
        }
        _ => return Err(release_error("release manifest schema is unsupported")),
    }
    let mut kernels = manifest
        .artifacts
        .iter()
        .filter(|artifact| artifact.name == "chariox-kernel");
    let kernel = kernels
        .next()
        .ok_or_else(|| release_error("release manifest does not contain the kernel artifact"))?;
    if kernels.next().is_some() || kernel.path != expected_kernel_manifest_path {
        return Err(release_error(
            "release manifest kernel artifact is ambiguous",
        ));
    }
    validate_digest(&kernel.sha256)?;
    let actual_kernel_digest = digest_regular_file(&resolved.kernel)?;
    if actual_kernel_digest != kernel.sha256 {
        return Err(release_error(
            "kernel artifact digest does not match the signed release",
        ));
    }
    Ok(VerifiedRelease {
        digest: actual_digest,
        kernel_binary: resolved.kernel,
    })
}

pub fn verify_release_evidence(
    manifest_path: &Path,
    signature_path: &Path,
    public_key_path: &Path,
    expected_digest: &str,
    expected_kernel_binary: &Path,
    trusted_builder_public_key_path: Option<&Path>,
) -> Result<VerifiedReleaseEvidence, DaemonError> {
    verify_release_evidence_with_kernel_manifest_path(
        manifest_path,
        signature_path,
        public_key_path,
        expected_digest,
        expected_kernel_binary,
        expected_kernel_binary,
        trusted_builder_public_key_path,
    )
}

pub fn verify_release_evidence_with_kernel_manifest_path(
    manifest_path: &Path,
    signature_path: &Path,
    public_key_path: &Path,
    expected_digest: &str,
    expected_kernel_binary: &Path,
    expected_kernel_manifest_path: &Path,
    trusted_builder_public_key_path: Option<&Path>,
) -> Result<VerifiedReleaseEvidence, DaemonError> {
    let verified = verify_release_with_kernel_manifest_path(
        manifest_path,
        signature_path,
        public_key_path,
        expected_digest,
        expected_kernel_binary,
        expected_kernel_manifest_path,
    )?;
    let resolved = resolve_release_paths(
        manifest_path,
        signature_path,
        public_key_path,
        expected_kernel_binary,
        expected_digest,
    )?;
    let active_release_path = resolved
        .active_release_root
        .ok_or_else(|| release_error("installed release has no active versioned layout"))?;
    let manifest_bytes =
        read_bounded_regular_file(&resolved.manifest, MAX_MANIFEST_BYTES, "release manifest")?;
    let manifest: ReleaseManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|_| release_error("release manifest is invalid"))?;
    let source_commit = manifest
        .source_commit
        .clone()
        .ok_or_else(|| release_error("release manifest source identity is unavailable"))?;
    let source_tree = manifest
        .source_tree
        .clone()
        .ok_or_else(|| release_error("release manifest source identity is unavailable"))?;
    let attestation = read_pinned_release_artifact(
        &manifest,
        "chariox-build-attestation",
        BUILD_ATTESTATION_PATH,
        &active_release_path,
    )?;
    let attestation_signature = read_pinned_release_artifact(
        &manifest,
        "chariox-build-attestation-signature",
        BUILD_ATTESTATION_SIGNATURE_PATH,
        &active_release_path,
    )?;
    let builder_public_key = read_pinned_release_artifact(
        &manifest,
        "chariox-builder-public-key",
        BUILDER_PUBLIC_KEY_PATH,
        &active_release_path,
    )?;
    let attestation_bytes =
        read_bounded_regular_file(&attestation, MAX_ATTESTATION_BYTES, "build attestation")?;
    let signature_bytes = read_bounded_regular_file(
        &attestation_signature,
        MAX_SIGNATURE_BYTES,
        "build attestation signature",
    )?;
    let public_key_bytes =
        read_bounded_regular_file(&builder_public_key, MAX_KEY_BYTES, "builder public key")?;
    let packaged_verifying_key = decode_verifying_key(&public_key_bytes)?;
    let verifying_key = if let Some(trusted_path) = trusted_builder_public_key_path {
        if !trusted_path.is_absolute()
            || trusted_path == Path::new("/")
            || trusted_path
                .components()
                .any(|component| matches!(component, Component::ParentDir))
        {
            return Err(release_error(
                "trusted builder public key path must be absolute and normalized",
            ));
        }
        let metadata = fs::symlink_metadata(trusted_path)
            .map_err(|error| release_io_error("trusted builder public key", error))?;
        if metadata.file_type().is_symlink() {
            return Err(release_error(
                "trusted builder public key must not be a symlink",
            ));
        }
        if !metadata.is_file() || metadata.len() > MAX_KEY_BYTES {
            return Err(release_error(
                "trusted builder public key is not a bounded regular file",
            ));
        }
        let trusted_path = fs::canonicalize(trusted_path)
            .map_err(|error| release_io_error("trusted builder public key", error))?;
        let managed_image_root = resolved
            .managed_image_root
            .as_deref()
            .ok_or_else(|| release_error("installed release has no managed image root"))?;
        if trusted_path.starts_with(managed_image_root) {
            return Err(release_error(
                "trusted builder public key must be outside the managed release image",
            ));
        }
        let trusted_bytes =
            read_bounded_regular_file(&trusted_path, MAX_KEY_BYTES, "trusted builder public key")?;
        let trusted_key = decode_verifying_key(&trusted_bytes)?;
        if trusted_key.to_bytes() != packaged_verifying_key.to_bytes() {
            return Err(release_error(
                "trusted builder public key does not match the signed release key",
            ));
        }
        trusted_key
    } else {
        packaged_verifying_key
    };
    let signature = decode_signature(&signature_bytes)?;
    verifying_key
        .verify(&attestation_bytes, &signature)
        .map_err(|_| release_error("build attestation signature is invalid"))?;
    let attestation: BuildAttestation = serde_json::from_slice(&attestation_bytes)
        .map_err(|_| release_error("build attestation is invalid"))?;
    let app_names = [
        "chariox-app-package",
        "chariox-app-wasm-worker",
        "chariox-app-node-worker",
    ];
    let app_count = manifest
        .artifacts
        .iter()
        .filter(|artifact| app_names.contains(&artifact.name.as_str()))
        .count();
    if app_count != 0 && app_count != app_names.len() {
        return Err(release_error(
            "release manifest contains an incomplete App artifact set",
        ));
    }
    let codec_names = [
        "libavcodec.so.61",
        "libavutil.so.59",
        "libva.so.2",
        "libva-drm.so.2",
        "libdrm.so.2",
        "COPYING.LGPLv2.1",
        "COPYING.VAAPI-MIT",
        "FFMPEG-NOTICE.txt",
    ];
    let codec_count = manifest
        .artifacts
        .iter()
        .filter(|artifact| codec_names.contains(&artifact.name.as_str()))
        .count();
    if codec_count != 0 && codec_count != codec_names.len() {
        return Err(release_error(
            "release manifest contains an incomplete display codec artifact set",
        ));
    }
    let has_builtin_apps_tree = manifest
        .artifacts
        .iter()
        .any(|artifact| artifact.name == BUILTIN_APPS_ARTIFACT_NAME);
    let mut boot_apps = manifest
        .artifacts
        .iter()
        .filter(|artifact| {
            artifact.name != BUILTIN_APPS_ARTIFACT_NAME
                && artifact.path.starts_with(BUILTIN_APPS_PATH)
        })
        .map(|artifact| artifact.name.as_str())
        .collect::<Vec<_>>();
    boot_apps.sort_unstable();
    if has_builtin_apps_tree && !boot_apps.is_empty() {
        return Err(release_error(
            "release manifest built-in Apps artifact layout is ambiguous",
        ));
    }
    if !has_builtin_apps_tree && boot_apps != BOOT_BUILTIN_APP_ARTIFACT_NAMES {
        return Err(release_error(
            "release manifest must list exactly the built-in Apps com.chariox.calendar and com.chariox.mail",
        ));
    }
    let has_gateway_tree = manifest
        .artifacts
        .iter()
        .any(|artifact| artifact.name == AGENT_TRIGGER_GATEWAY_ARTIFACT_NAME);
    let has_gateway_archive = manifest
        .artifacts
        .iter()
        .any(|artifact| artifact.name == BOOT_AGENT_TRIGGER_GATEWAY_ARTIFACT_NAME);
    if has_gateway_tree && has_gateway_archive {
        return Err(release_error(
            "release manifest agent trigger gateway artifact layout is ambiguous",
        ));
    }
    let mut expected_names = vec![
        "chariox-kernel",
        "chariox-managed-bootstrap",
        "chariox-relay",
    ];
    if app_count == app_names.len() {
        expected_names.extend(app_names);
    }
    if manifest
        .artifacts
        .iter()
        .any(|artifact| artifact.name == "chariox")
    {
        expected_names.push("chariox");
    }
    if codec_count == codec_names.len() {
        expected_names.extend(codec_names);
    }
    expected_names.push(BUILTIN_APPS_ARTIFACT_NAME);
    if has_gateway_tree || has_gateway_archive {
        expected_names.push(AGENT_TRIGGER_GATEWAY_ARTIFACT_NAME);
    }
    if attestation.schema_version != 1
        || !is_git_object_id(&attestation.source_commit)
        || !is_git_object_id(&attestation.source_tree)
        || attestation.source_commit != source_commit
        || attestation.source_tree != source_tree
        || attestation.target != expected_release_target()
        || attestation.artifacts.len() != expected_names.len()
    {
        return Err(release_error(
            "build attestation source identity or target is invalid",
        ));
    }
    for (artifact, expected_name) in attestation.artifacts.iter().zip(expected_names) {
        if artifact.name != expected_name {
            return Err(release_error(
                "build attestation artifact order or identity is invalid",
            ));
        }
        validate_digest(&artifact.sha256)?;
    }
    let kernel_artifact = &attestation.artifacts[0];
    let manifest_kernel = manifest
        .artifacts
        .iter()
        .find(|artifact| artifact.name == "chariox-kernel")
        .ok_or_else(|| release_error("release manifest does not contain the kernel artifact"))?;
    if kernel_artifact.sha256 != manifest_kernel.sha256 {
        return Err(release_error(
            "build attestation kernel artifact does not match the signed release",
        ));
    }
    let manifest_supervisor = manifest
        .artifacts
        .iter()
        .find(|artifact| artifact.name == "chariox-managed-bootstrap")
        .ok_or_else(|| {
            release_error("release manifest does not contain the managed bootstrap artifact")
        })?;
    let _supervisor = read_pinned_release_artifact(
        &manifest,
        "chariox-managed-bootstrap",
        MANAGED_BOOTSTRAP_PATH,
        &active_release_path,
    )?;
    if manifest_supervisor.path != Path::new(MANAGED_BOOTSTRAP_PATH)
        || manifest_supervisor.sha256 != attestation.artifacts[1].sha256
    {
        return Err(release_error(
            "build attestation supervisor artifact does not match the signed release",
        ));
    }
    for artifact in &attestation.artifacts[3..] {
        if artifact.name == BUILTIN_APPS_ARTIFACT_NAME {
            let apps_dir = active_release_path.join("usr/local/share/chariox/apps");
            let actual_tree_digest = digest_builtin_apps_tree(&apps_dir)?;
            if has_builtin_apps_tree {
                verify_pinned_release_tree_artifact(
                    &manifest,
                    BUILTIN_APPS_ARTIFACT_NAME,
                    BUILTIN_APPS_PATH,
                    &actual_tree_digest,
                )?;
            } else {
                for name in BOOT_BUILTIN_APP_ARTIFACT_NAMES {
                    read_pinned_release_artifact(
                        &manifest,
                        name,
                        &format!("{BUILTIN_APPS_PATH}/{name}"),
                        &active_release_path,
                    )?;
                }
            }
            if actual_tree_digest != artifact.sha256 {
                return Err(release_error(
                    "build attestation chariox-builtin-apps artifact does not match the signed release",
                ));
            }
            continue;
        }
        if artifact.name == AGENT_TRIGGER_GATEWAY_ARTIFACT_NAME {
            let gateway_dir =
                active_release_path.join("usr/local/share/chariox/agent-trigger-gateway");
            let actual_tree_digest = digest_agent_trigger_gateway_tree(&gateway_dir)?;
            if has_gateway_tree {
                verify_pinned_release_tree_artifact(
                    &manifest,
                    AGENT_TRIGGER_GATEWAY_ARTIFACT_NAME,
                    AGENT_TRIGGER_GATEWAY_PATH,
                    &actual_tree_digest,
                )?;
            } else {
                verify_pinned_release_manifest_entry(
                    &manifest,
                    BOOT_AGENT_TRIGGER_GATEWAY_ARTIFACT_NAME,
                    AGENT_TRIGGER_GATEWAY_PATH,
                )?;
            }
            if actual_tree_digest != artifact.sha256 {
                return Err(release_error(
                    "build attestation chariox-agent-trigger-gateway artifact does not match the signed release",
                ));
            }
            continue;
        }
        let installed_path = if codec_names.contains(&artifact.name.as_str()) {
            format!("/usr/local/lib/chariox/display-codecs/{}", artifact.name)
        } else {
            format!("/usr/local/bin/{}", artifact.name)
        };
        let path = read_pinned_release_artifact(
            &manifest,
            &artifact.name,
            &installed_path,
            &active_release_path,
        )?;
        if digest_regular_file(&path)? != artifact.sha256 {
            return Err(release_error(&format!(
                "build attestation {} artifact does not match the signed release",
                artifact.name
            )));
        }
    }
    Ok(VerifiedReleaseEvidence {
        digest: verified.digest,
        source_commit,
        source_tree,
        #[cfg(any(target_os = "linux", any(test, feature = "test-support")))]
        target: attestation.target,
        active_release_path,
        manifest_signature_verified: true,
        manifest_digest_verified: true,
        kernel_artifact_verified: true,
    })
}

pub fn verify_managed_bootstrap_service_binding(
    release: &VerifiedReleaseEvidence,
    service_unit_path: &Path,
    service_wants_path: &Path,
) -> Result<(), DaemonError> {
    let manifest_path = release
        .active_release_path
        .join("usr/lib/chariox/release-manifest.json");
    let manifest_bytes =
        read_bounded_regular_file(&manifest_path, MAX_MANIFEST_BYTES, "release manifest")?;
    let manifest: ReleaseManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|_| release_error("release manifest is invalid"))?;
    let service = read_pinned_release_artifact(
        &manifest,
        "chariox-managed-bootstrap.service",
        MANAGED_BOOTSTRAP_SERVICE_PATH,
        &release.active_release_path,
    )?;
    let service_bytes = read_bounded_regular_file(
        &service,
        MAX_SERVICE_UNIT_BYTES,
        "managed bootstrap service",
    )?;
    let service_text = std::str::from_utf8(&service_bytes)
        .map_err(|_| release_error("managed bootstrap service is not UTF-8"))?;
    if !service_text
        .lines()
        .any(|line| line.trim() == "ExecStart=/usr/local/bin/chariox-managed-bootstrap")
    {
        return Err(release_error(
            "managed bootstrap service is not bound to the managed bootstrap binary",
        ));
    }
    require_release_symlink(service_unit_path, &service)?;
    require_release_symlink(service_wants_path, &service)?;
    let service_dir = service_unit_path
        .parent()
        .ok_or_else(|| release_error("managed bootstrap service path has no directory"))?;
    let wants_dir = service_wants_path
        .parent()
        .ok_or_else(|| release_error("managed bootstrap wants path has no directory"))?;
    for name in RETIRED_SERVICE_NAMES {
        for path in [service_dir.join(name), wants_dir.join(name)] {
            if fs::symlink_metadata(&path).is_ok() {
                return Err(release_error("retired Chariox service residue is present"));
            }
        }
    }
    Ok(())
}

fn require_release_symlink(path: &Path, expected: &Path) -> Result<(), DaemonError> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| release_io_error("managed bootstrap service binding", error))?;
    if !metadata.file_type().is_symlink() {
        return Err(release_error(
            "managed bootstrap service binding is not a release symlink",
        ));
    }
    let actual = fs::canonicalize(path)
        .map_err(|error| release_io_error("managed bootstrap service binding", error))?;
    if actual != expected {
        return Err(release_error(
            "managed bootstrap service is not bound to the active release",
        ));
    }
    Ok(())
}

struct ResolvedReleasePaths {
    manifest: PathBuf,
    signature: PathBuf,
    public_key: PathBuf,
    kernel: PathBuf,
    active_release_root: Option<PathBuf>,
    managed_image_root: Option<PathBuf>,
}

fn resolve_release_paths(
    manifest: &Path,
    signature: &Path,
    public_key: &Path,
    kernel: &Path,
    expected_digest: &str,
) -> Result<ResolvedReleasePaths, DaemonError> {
    let facades = [manifest, signature, public_key, kernel];
    let symlinked = facades
        .iter()
        .map(|path| {
            fs::symlink_metadata(path)
                .map(|metadata| metadata.file_type().is_symlink())
                .map_err(|error| release_io_error("release path", error))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if symlinked.iter().all(|value| !value) {
        return Ok(ResolvedReleasePaths {
            manifest: manifest.to_path_buf(),
            signature: signature.to_path_buf(),
            public_key: public_key.to_path_buf(),
            kernel: kernel.to_path_buf(),
            active_release_root: None,
            managed_image_root: None,
        });
    }
    if !symlinked.iter().all(|value| *value) {
        return Err(release_error(
            "installed release path layout is inconsistent",
        ));
    }

    let digest = expected_digest
        .strip_prefix("sha256:")
        .filter(|value| value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or_else(|| release_error("managed release digest is invalid"))?;
    let resolved = facades
        .iter()
        .map(|path| fs::canonicalize(path).map_err(|error| release_io_error("release path", error)))
        .collect::<Result<Vec<_>, _>>()?;
    let expected_release_root = fs::canonicalize(
        manifest
            .parent()
            .ok_or_else(|| release_error("release manifest path has no parent"))?,
    )
    .map_err(|error| release_io_error("release path", error))?
    .join("releases")
    .join(digest);
    let release_root = release_root_for_manifest(&resolved[0])
        .filter(|root| root == &expected_release_root)
        .ok_or_else(|| release_error("installed release path is outside the pinned release"))?;
    let expected = [
        release_root.join("usr/lib/chariox/release-manifest.json"),
        release_root.join("usr/lib/chariox/release-manifest.sig"),
        release_root.join("usr/lib/chariox/release-public-key"),
        release_root.join("usr/local/bin/chariox-kernel"),
    ];
    if resolved != expected {
        return Err(release_error(
            "installed release path is outside the pinned release",
        ));
    }
    let managed_image_root = fs::canonicalize(
        manifest
            .parent()
            .ok_or_else(|| release_error("release manifest path has no parent"))?,
    )
    .map_err(|error| release_io_error("release image root", error))?;
    Ok(ResolvedReleasePaths {
        manifest: resolved[0].clone(),
        signature: resolved[1].clone(),
        public_key: resolved[2].clone(),
        kernel: resolved[3].clone(),
        active_release_root: Some(release_root),
        managed_image_root: Some(managed_image_root),
    })
}

fn read_pinned_release_artifact(
    manifest: &ReleaseManifest,
    name: &str,
    expected_path: &str,
    release_root: &Path,
) -> Result<PathBuf, DaemonError> {
    let mut artifacts = manifest
        .artifacts
        .iter()
        .filter(|artifact| artifact.name == name);
    let artifact = artifacts
        .next()
        .ok_or_else(|| release_error(&format!("release manifest does not contain {name}")))?;
    if artifacts.next().is_some() || artifact.path != Path::new(expected_path) {
        return Err(release_error(&format!(
            "release manifest {name} artifact is ambiguous"
        )));
    }
    validate_digest(&artifact.sha256)?;
    let relative = expected_path
        .strip_prefix('/')
        .ok_or_else(|| release_error("release artifact path is invalid"))?;
    let path = release_root.join(relative);
    if digest_regular_file(&path)? != artifact.sha256 {
        return Err(release_error(&format!(
            "release manifest {name} artifact digest does not match the signed release"
        )));
    }
    Ok(path)
}

fn verify_pinned_release_tree_artifact(
    manifest: &ReleaseManifest,
    name: &str,
    expected_path: &str,
    actual_digest: &str,
) -> Result<(), DaemonError> {
    let mut artifacts = manifest
        .artifacts
        .iter()
        .filter(|artifact| artifact.name == name);
    let artifact = artifacts
        .next()
        .ok_or_else(|| release_error(&format!("release manifest does not contain {name}")))?;
    if artifacts.next().is_some() || artifact.path != Path::new(expected_path) {
        return Err(release_error(&format!(
            "release manifest {name} artifact is ambiguous"
        )));
    }
    validate_digest(&artifact.sha256)?;
    if actual_digest != artifact.sha256 {
        return Err(release_error(&format!(
            "release manifest {name} artifact digest does not match the signed release"
        )));
    }
    Ok(())
}

fn verify_pinned_release_manifest_entry(
    manifest: &ReleaseManifest,
    name: &str,
    expected_path: &str,
) -> Result<(), DaemonError> {
    let mut artifacts = manifest
        .artifacts
        .iter()
        .filter(|artifact| artifact.name == name);
    let artifact = artifacts
        .next()
        .ok_or_else(|| release_error(&format!("release manifest does not contain {name}")))?;
    if artifacts.next().is_some() || artifact.path != Path::new(expected_path) {
        return Err(release_error(&format!(
            "release manifest {name} artifact is ambiguous"
        )));
    }
    validate_digest(&artifact.sha256)
}

fn is_valid_gateway_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn digest_agent_trigger_gateway_tree(dir: &Path) -> Result<String, DaemonError> {
    let metadata = fs::symlink_metadata(dir)
        .map_err(|error| release_io_error("agent trigger gateway tree", error))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(release_error(
            "agent trigger gateway tree must be a directory, not a symlink",
        ));
    }
    #[cfg(unix)]
    let dir_mode = {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o7777
    };
    #[cfg(not(unix))]
    let dir_mode = 0o755_u32;

    let mut hash = Sha256::new();
    hash.update(format!("directory:1:.:{dir_mode}:"));
    let mut files = BTreeSet::new();
    let mut buffer = [0_u8; 64 * 1024];

    fn walk(
        current: &Path,
        prefix: &str,
        hash: &mut Sha256,
        files: &mut BTreeSet<String>,
        buffer: &mut [u8; 64 * 1024],
    ) -> Result<(), DaemonError> {
        let mut names = Vec::new();
        for entry in fs::read_dir(current)
            .map_err(|error| release_io_error("agent trigger gateway tree", error))?
        {
            let entry =
                entry.map_err(|error| release_io_error("agent trigger gateway tree", error))?;
            let name = entry.file_name().into_string().map_err(|_| {
                release_error("agent trigger gateway tree contains a non-UTF-8 file name")
            })?;
            names.push(name);
        }
        names.sort();

        for name in names {
            if !is_valid_gateway_segment(&name) {
                return Err(release_error(&format!(
                    "agent trigger gateway tree contains unsupported path: {name}"
                )));
            }
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let path = current.join(&name);
            let entry_meta = fs::symlink_metadata(&path)
                .map_err(|error| release_io_error("agent trigger gateway entry", error))?;
            if entry_meta.file_type().is_symlink() {
                return Err(release_error(
                    "agent trigger gateway tree contains a symbolic link",
                ));
            }
            #[cfg(unix)]
            let mode = {
                use std::os::unix::fs::PermissionsExt;
                entry_meta.permissions().mode() & 0o7777
            };
            if entry_meta.is_dir() {
                #[cfg(not(unix))]
                let mode = 0o755_u32;
                hash.update(format!("directory:{}:{rel}:{mode}:", rel.len()));
                walk(&path, &rel, hash, files, buffer)?;
            } else if entry_meta.is_file() {
                #[cfg(not(unix))]
                let mode = 0o644_u32;
                if files.len() >= MAX_GATEWAY_FILES {
                    return Err(release_error(
                        "agent trigger gateway tree exceeds file count limit",
                    ));
                }
                hash.update(format!(
                    "file:{}:{rel}:{mode}:{}:",
                    rel.len(),
                    entry_meta.len()
                ));
                let mut file = File::open(&path)
                    .map_err(|error| release_io_error("agent trigger gateway entry", error))?;
                let mut total_read = 0_u64;
                loop {
                    let read = file
                        .read(buffer)
                        .map_err(|error| release_io_error("agent trigger gateway entry", error))?;
                    if read == 0 {
                        break;
                    }
                    total_read += read as u64;
                    hash.update(&buffer[..read]);
                }
                if total_read != entry_meta.len() {
                    return Err(release_error(
                        "agent trigger gateway entry changed size while hashing",
                    ));
                }
                files.insert(rel);
            } else {
                return Err(release_error(
                    "agent trigger gateway tree contains an unsupported file type",
                ));
            }
        }
        Ok(())
    }

    walk(dir, "", &mut hash, &mut files, &mut buffer)?;
    if !files.contains("agent-trigger-main.mjs")
        || !files.contains("agent-trigger-assets/viewer.js")
    {
        return Err(release_error(
            "agent trigger gateway tree must include agent-trigger-main.mjs and agent-trigger-assets/viewer.js",
        ));
    }
    Ok(format!("sha256:{:x}", hash.finalize()))
}

fn is_valid_builtin_app_id(id: &str) -> bool {
    !id.is_empty()
        && !id.contains("..")
        && id.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-')
        })
        && id
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && id
            .bytes()
            .last()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
}

fn digest_builtin_apps_tree(dir: &Path) -> Result<String, DaemonError> {
    let metadata =
        fs::symlink_metadata(dir).map_err(|error| release_io_error("built-in Apps tree", error))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(release_error(
            "built-in Apps tree must be a directory, not a symlink",
        ));
    }
    #[cfg(unix)]
    let dir_mode = {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o7777
    };
    #[cfg(not(unix))]
    let dir_mode = 0o755_u32;

    let mut names = Vec::new();
    for entry in fs::read_dir(dir).map_err(|error| release_io_error("built-in Apps tree", error))? {
        let entry = entry.map_err(|error| release_io_error("built-in Apps tree", error))?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| release_error("built-in Apps tree contains a non-UTF-8 file name"))?;
        names.push(name);
    }
    names.sort();

    let mut hash = Sha256::new();
    hash.update(format!("directory:1:.:{dir_mode}:"));
    let mut archives = BTreeSet::new();
    let mut pins = BTreeSet::new();
    let mut buffer = [0_u8; 64 * 1024];

    for name in names {
        let path = dir.join(&name);
        let entry_meta = fs::symlink_metadata(&path)
            .map_err(|error| release_io_error("built-in Apps entry", error))?;
        if entry_meta.file_type().is_symlink() || !entry_meta.is_file() {
            return Err(release_error(
                "built-in Apps tree must be flat and contain only regular files",
            ));
        }
        if let Some(app_id) = name.strip_suffix(".chariox-app") {
            if !is_valid_builtin_app_id(app_id) {
                return Err(release_error(&format!(
                    "built-in Apps tree contains unsupported file: {name}"
                )));
            }
            archives.insert(app_id.to_owned());
        } else if let Some(app_id) = name.strip_suffix(".publisher.json") {
            if !is_valid_builtin_app_id(app_id) {
                return Err(release_error(&format!(
                    "built-in Apps tree contains unsupported file: {name}"
                )));
            }
            pins.insert(app_id.to_owned());
        } else {
            return Err(release_error(&format!(
                "built-in Apps tree contains unsupported file: {name}"
            )));
        }
        #[cfg(unix)]
        let file_mode = {
            use std::os::unix::fs::PermissionsExt;
            entry_meta.permissions().mode() & 0o7777
        };
        #[cfg(not(unix))]
        let file_mode = 0o644_u32;

        hash.update(format!(
            "file:{}:{}:{file_mode}:{}:",
            name.len(),
            name,
            entry_meta.len()
        ));
        let mut file =
            File::open(&path).map_err(|error| release_io_error("built-in Apps entry", error))?;
        let mut total_read = 0_u64;
        loop {
            let read = file
                .read(&mut buffer)
                .map_err(|error| release_io_error("built-in Apps entry", error))?;
            if read == 0 {
                break;
            }
            total_read += read as u64;
            hash.update(&buffer[..read]);
        }
        if total_read != entry_meta.len() {
            return Err(release_error(
                "built-in Apps entry changed size while hashing",
            ));
        }
    }
    if archives != pins {
        return Err(release_error(
            "built-in Apps tree contains unpaired archive or publisher pin files",
        ));
    }
    if !archives.contains("com.chariox.mail") {
        return Err(release_error(
            "built-in Apps tree must include com.chariox.mail.chariox-app and com.chariox.mail.publisher.json",
        ));
    }
    Ok(format!("sha256:{:x}", hash.finalize()))
}

fn expected_release_target_for(os: &str, arch: &str) -> &'static str {
    match (os, arch) {
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        _ => "unsupported",
    }
}

fn expected_release_target() -> &'static str {
    expected_release_target_for(std::env::consts::OS, std::env::consts::ARCH)
}

fn release_root_for_manifest(path: &Path) -> Option<PathBuf> {
    let expected = ["release-manifest.json", "chariox", "lib", "usr"];
    let mut current = path;
    for name in expected {
        if current.file_name()? != name {
            return None;
        }
        current = current.parent()?;
    }
    Some(current.to_path_buf())
}

fn read_bounded_regular_file(
    path: &Path,
    max_bytes: u64,
    label: &'static str,
) -> Result<Vec<u8>, DaemonError> {
    let metadata = fs::symlink_metadata(path).map_err(|error| release_io_error(label, error))?;
    if metadata.file_type().is_symlink() || !metadata.is_file() || metadata.len() > max_bytes {
        return Err(release_error(&format!(
            "{label} is not a bounded regular file"
        )));
    }
    fs::read(path).map_err(|error| release_io_error(label, error))
}

fn digest_regular_file(path: &Path) -> Result<String, DaemonError> {
    let metadata =
        fs::symlink_metadata(path).map_err(|error| release_io_error("kernel artifact", error))?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(release_error("kernel artifact is not a regular file"));
    }
    let mut file = File::open(path).map_err(|error| release_io_error("kernel artifact", error))?;
    let mut hash = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| release_io_error("kernel artifact", error))?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    Ok(format!("sha256:{:x}", hash.finalize()))
}

fn decode_verifying_key(bytes: &[u8]) -> Result<VerifyingKey, DaemonError> {
    let decoded = decode_text_bytes(bytes, 32, "release public key")?;
    let key: [u8; 32] = decoded
        .try_into()
        .map_err(|_| release_error("release public key has the wrong length"))?;
    VerifyingKey::from_bytes(&key).map_err(|_| release_error("release public key is invalid"))
}

fn decode_signature(bytes: &[u8]) -> Result<Signature, DaemonError> {
    let decoded = decode_text_bytes(bytes, 64, "release signature")?;
    Signature::from_slice(&decoded).map_err(|_| release_error("release signature is invalid"))
}

fn decode_text_bytes(bytes: &[u8], expected: usize, label: &str) -> Result<Vec<u8>, DaemonError> {
    let value = std::str::from_utf8(bytes)
        .map_err(|_| release_error(&format!("{label} is not text")))?
        .trim();
    let decoded =
        if value.len() == expected * 2 && value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            (0..value.len())
                .step_by(2)
                .map(|index| u8::from_str_radix(&value[index..index + 2], 16))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| release_error(&format!("{label} is invalid hex")))?
        } else {
            base64::engine::general_purpose::STANDARD
                .decode(value)
                .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(value))
                .map_err(|_| release_error(&format!("{label} is invalid base64")))?
        };
    if decoded.len() != expected {
        return Err(release_error(&format!("{label} has the wrong length")));
    }
    Ok(decoded)
}

fn validate_digest(value: &str) -> Result<(), DaemonError> {
    if value.len() == 71
        && value.starts_with("sha256:")
        && value[7..]
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Ok(());
    }
    Err(release_error("release artifact digest is invalid"))
}

fn is_git_object_id(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn release_io_error(label: &'static str, error: io::Error) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "verify managed kernel release",
        message: format!("{label}: {error}"),
    }
}

fn release_error(message: &str) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "verify managed kernel release",
        message: message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::expected_release_target_for;

    #[test]
    fn expected_release_target_supports_linux_x86_64_and_aarch64() {
        assert_eq!(
            expected_release_target_for("linux", "x86_64"),
            "x86_64-unknown-linux-gnu"
        );
        assert_eq!(
            expected_release_target_for("linux", "aarch64"),
            "aarch64-unknown-linux-gnu"
        );
        assert_eq!(
            expected_release_target_for("linux", "riscv64"),
            "unsupported"
        );
    }
}
