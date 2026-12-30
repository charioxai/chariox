// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 1042: Chariox's own signed latest-release feed and Setup-installed self-update.
//!
//! Setup-installed kernels (`~/.local/share/chariox/machines/<installId>/`) carry their pinned
//! Ed25519 release public key (`release-public-pin`), marker (`install.json`), versioned
//! `releases/<manifest-sha256>/` directories, and atomic `current` symlink.
//!
//! This module:
//! 1. Recognizes Setup-installed kernels on Linux (`linux-x64`, `linux-arm64`) and macOS
//!    (`darwin-arm64`) from files alone (no subprocesses during checks).
//! 2. Fetches and Ed25519-verifies the signed latest-release feed (`latest.json` + `latest.sig`,
//!    `chariox.latest-release.v1`) against `<root>/release-public-pin`.
//! 3. On an explicit `ApplyComponentUpdate`, downloads and verifies the signed
//!    release bundle (`manifest.json`, `manifest.sig`, `.tar.gz`), extracts safely into
//!    `<root>/releases/<manifest-sha256>`, verifies `--print-local-daemon-protocol-version` and
//!    `--handover-format`, atomically flips `<root>/current` + `<root>/install.json` while
//!    preserving Setup's exact 5-entry root layout, and supports atomic rollback if hot reload
//!    is refused.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use ed25519_dalek::{Signature, Verifier as _, VerifyingKey};
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::runtime::bounded_process::capture;

pub const DEFAULT_FEED_URL: &str =
    "https://github.com/charioxai/chariox/releases/latest/download/latest.json";
pub const FEED_URL_ENV: &str = "CHARIOX_RELEASE_FEED_URL";
const FEED_SCHEMA: &str = "chariox.latest-release.v1";
const BUNDLE_SCHEMA: &str = "chariox.release-bundle.v1";
const INSTALL_FORMAT: &str = "chariox.machine-install.v1";
const USER_AGENT: &str = "chariox-kernel/chariox-updates";
const FEED_TIMEOUT: Duration = Duration::from_secs(10);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const PREPARE_OPENCODE_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_FEED_BYTES: u64 = 256 * 1024;
const MAX_SIGNATURE_BYTES: u64 = 1024;
const MAX_INSTALL_MARKER_BYTES: u64 = 64 * 1024;
// Row 2306: scripts/release-limits.mjs reads these four and refuses to build a release that passes
// half of one. An installed kernel keeps the values it was built with, so raising them here does
// not let it install a bigger release.
const MAX_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ARCHIVE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_UNPACKED_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const MAX_ARCHIVE_FILES: usize = 50_000;
const MIN_SETUP_PROTOCOL: u64 = 479;

/// A verified Setup-installed Chariox kernel on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharioxSetup {
    pub root: PathBuf,
    pub install_id: String,
    pub public_key_hex: String,
    pub platform: &'static str,
}

/// State captured when `<root>/current` and `<root>/install.json` have been swapped to a new
/// release, allowing atomic rollback if in-place hot reload is refused.
#[derive(Debug, Clone)]
pub struct ActivatedCharioxUpdate {
    pub root: PathBuf,
    pub install_id: String,
    pub previous_current_target: PathBuf,
    pub previous_install_json: Vec<u8>,
    pub target_program: PathBuf,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LatestReleaseFeed {
    schema: String,
    version: String,
    published_at: String,
    release_base: String,
    platforms: BTreeMap<String, FeedPlatform>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FeedPlatform {
    archive: String,
    archive_sha256: String,
    archive_size: u64,
    manifest: String,
    manifest_sha256: String,
    signature: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BundleManifest {
    schema: String,
    version: String,
    platform: String,
    #[serde(default)]
    source_commit: Option<String>,
    #[serde(default)]
    source_tree: Option<String>,
    files: Vec<BundleFile>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BundleFile {
    path: String,
    size: u64,
    sha256: String,
    mode: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InstallMarker {
    format: String,
    install_id: String,
    service: String,
    port: u16,
    release_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unit_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unit_content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_tree: Option<String>,
    #[serde(flatten)]
    extra: BTreeMap<String, serde_json::Value>,
}

pub fn current_platform() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("linux-x64"),
        ("linux", "aarch64") => Some("linux-arm64"),
        ("macos", "aarch64") => Some("darwin-arm64"),
        _ => None,
    }
}

pub fn official_feed_url() -> String {
    std::env::var(FEED_URL_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_FEED_URL.to_string())
}

/// Recognizes a Setup-installed Chariox kernel (`<root>/releases/<64-hex>/bin/chariox-kernel`)
/// and returns its verified Setup descriptor plus the release version from its active manifest.
pub fn detect_setup_install(executable: &Path) -> Option<(CharioxSetup, Option<String>)> {
    let platform = current_platform()?;
    detect_setup_install_for_platform(executable, platform)
}

pub fn detect_setup_install_for_platform(
    executable: &Path,
    platform: &'static str,
) -> Option<(CharioxSetup, Option<String>)> {
    let canonical = fs::canonicalize(executable).ok()?;
    let bin_dir = canonical.parent()?;
    if bin_dir.file_name()?.to_str()? != "bin" {
        return None;
    }
    let release_dir = bin_dir.parent()?;
    let release_hex = release_dir.file_name()?.to_str()?;
    if !is_sha256_hex(release_hex) {
        return None;
    }
    let releases_dir = release_dir.parent()?;
    if releases_dir.file_name()?.to_str()? != "releases" {
        return None;
    }
    let root = releases_dir.parent()?;
    if !is_user_owned_dir(root) || !is_user_owned_dir(releases_dir) {
        return None;
    }

    let marker_bytes = read_user_regular(&root.join("install.json"), MAX_INSTALL_MARKER_BYTES)?;
    let marker: InstallMarker = serde_json::from_slice(&marker_bytes).ok()?;
    if marker.format != INSTALL_FORMAT
        || !is_valid_install_id(&marker.install_id)
        || !is_sha256_digest(&marker.release_digest)
    {
        return None;
    }

    let pin_bytes = read_user_regular(&root.join("release-public-pin"), 256)?;
    let public_key_hex = std::str::from_utf8(&pin_bytes).ok()?.trim().to_string();
    decode_verifying_key(&public_key_hex).ok()?;

    let current_target = fs::read_link(root.join("current")).ok()?;
    let current_str = current_target.to_str()?;
    let current_hex = current_str.strip_prefix("releases/")?;
    if !is_sha256_hex(current_hex) {
        return None;
    }

    let version = read_manifest_version(&release_dir.join("manifest.json"))
        .unwrap_or_else(|| crate::release_version().to_string());

    Some((
        CharioxSetup {
            root: root.to_path_buf(),
            install_id: marker.install_id,
            public_key_hex,
            platform,
        },
        Some(version),
    ))
}

/// An open, cryptographically verified `bin/chariox-setup` belonging to the
/// running kernel's own signed release bundle.
pub struct VerifiedSetupExecutable {
    pub file: File,
    pub path: PathBuf,
    pub sha256: String,
    pub size: u64,
    pub release_dir: PathBuf,
}

/// Opens and verifies the running kernel's own installed `bin/chariox-setup`
/// against its signed release manifest (`manifest.json` + `manifest.sig` +
/// `release-public-pin`). Never searches `PATH` and never falls back to
/// `~/.local/bin/chariox-setup`.
pub fn open_verified_installed_setup(kernel_exe: &Path) -> Result<VerifiedSetupExecutable, String> {
    let platform = current_platform()
        .ok_or_else(|| "Slices repair is not supported on this platform.".to_string())?;
    open_verified_installed_setup_for_platform(kernel_exe, platform)
}

pub fn open_verified_installed_setup_for_platform(
    kernel_exe: &Path,
    platform: &'static str,
) -> Result<VerifiedSetupExecutable, String> {
    let (setup, _) = detect_setup_install_for_platform(kernel_exe, platform).ok_or_else(|| {
        "This machine does not have a verified Chariox Setup release installation.".to_string()
    })?;
    let canonical_kernel = fs::canonicalize(kernel_exe)
        .map_err(|_| "Could not resolve the running Chariox release.".to_string())?;
    let release_dir = canonical_kernel
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| "Could not resolve the running Chariox release directory.".to_string())?
        .to_path_buf();
    let release_hex = release_dir
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| is_sha256_hex(name))
        .ok_or_else(|| "The running Chariox release directory is not valid.".to_string())?;

    let manifest_bytes = read_user_regular(&release_dir.join("manifest.json"), MAX_MANIFEST_BYTES)
        .ok_or_else(|| "The installed release manifest is missing or unreadable.".to_string())?;
    if sha256_hex(&manifest_bytes) != release_hex {
        return Err("The installed release manifest does not match this release.".to_string());
    }
    let sig_bytes = read_user_regular(&release_dir.join("manifest.sig"), MAX_SIGNATURE_BYTES)
        .ok_or_else(|| "The installed release signature is missing or unreadable.".to_string())?;
    let sig_text = std::str::from_utf8(&sig_bytes)
        .map_err(|_| "The installed release signature is invalid.".to_string())?
        .trim();
    let verifying_key = decode_verifying_key(&setup.public_key_hex)
        .map_err(|_| "The installed release signing key is invalid.".to_string())?;
    verify_signature(
        &verifying_key,
        &manifest_bytes,
        sig_text,
        "installed release manifest",
    )
    .map_err(|_| "The installed release manifest signature could not be verified.".to_string())?;

    let manifest: BundleManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|_| "The installed release manifest is invalid.".to_string())?;
    if manifest.schema != BUNDLE_SCHEMA || manifest.platform != setup.platform {
        return Err("The installed release manifest does not match this machine.".to_string());
    }
    let entry = manifest
        .files
        .iter()
        .find(|file| file.path == "bin/chariox-setup")
        .ok_or_else(|| "The installed release manifest does not list Chariox Setup.".to_string())?;
    if !is_sha256_hex(&entry.sha256) {
        return Err("The installed release manifest has an invalid Setup checksum.".to_string());
    }

    let setup_path = release_dir.join("bin").join("chariox-setup");
    let mut open_opts = OpenOptions::new();
    open_opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        open_opts.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = open_opts.open(&setup_path).map_err(|_| {
        "The installed Chariox Setup file is missing or not a regular file.".to_string()
    })?;
    let meta = file
        .metadata()
        .map_err(|_| "Could not inspect the installed Chariox Setup file.".to_string())?;
    if !meta.is_file() {
        return Err("The installed Chariox Setup file is not a regular file.".to_string());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let uid = unsafe { libc::geteuid() };
        if (meta.uid() != uid && meta.uid() != 0) || (meta.mode() & 0o022) != 0 {
            return Err(
                "The installed Chariox Setup file has unsafe ownership or permissions.".to_string(),
            );
        }
    }
    if meta.len() != entry.size {
        return Err(
            "The installed Chariox Setup file was modified and does not match the signed release."
                .to_string(),
        );
    }
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|_| "Could not read the installed Chariox Setup file.".to_string())?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > entry.size {
            return Err(
                "The installed Chariox Setup file was modified and does not match the signed release."
                    .to_string(),
            );
        }
        hasher.update(&buf[..n]);
    }
    if total != entry.size || hex_encode(&hasher.finalize()) != entry.sha256 {
        return Err(
            "The installed Chariox Setup file was modified and does not match the signed release."
                .to_string(),
        );
    }
    file.seek(SeekFrom::Start(0))
        .map_err(|_| "Could not rewind the verified Chariox Setup file.".to_string())?;

    Ok(VerifiedSetupExecutable {
        file,
        path: setup_path,
        sha256: entry.sha256.clone(),
        size: entry.size,
        release_dir,
    })
}

/// Checks the signed Chariox latest-release feed for `setup.platform`.
pub fn latest_release(feed_url: &str, setup: &CharioxSetup) -> Result<String, String> {
    let feed = fetch_verified_feed(feed_url, &setup.public_key_hex)?;
    if !feed.platforms.contains_key(setup.platform) {
        return Err(format!(
            "Chariox {} has no release bundle for {}",
            feed.version, setup.platform
        ));
    }
    Ok(feed.version)
}

/// Downloads, cryptographically verifies, stages, and activates `expected_version` for a
/// Setup-installed kernel, returning rollback state for the caller's hot reload step.
pub fn stage_and_activate(
    feed_url: &str,
    setup: &CharioxSetup,
    expected_version: &str,
) -> Result<ActivatedCharioxUpdate, String> {
    let feed = fetch_verified_feed(feed_url, &setup.public_key_hex)?;
    if feed.version != expected_version {
        return Err(format!(
            "signed feed moved to {} while updating to {expected_version}",
            feed.version
        ));
    }
    let platform_entry = feed.platforms.get(setup.platform).ok_or_else(|| {
        format!(
            "Chariox {expected_version} has no bundle for {}",
            setup.platform
        )
    })?;

    let verifying_key = decode_verifying_key(&setup.public_key_hex)?;
    let release_base = feed.release_base.trim_end_matches('/');

    let manifest_url = format!("{release_base}/{}", platform_entry.manifest);
    let sig_url = format!("{release_base}/{}", platform_entry.signature);
    let manifest_bytes = http_get_bytes(&manifest_url, FEED_TIMEOUT, MAX_MANIFEST_BYTES)?;
    let manifest_sha = sha256_hex(&manifest_bytes);
    if manifest_sha != platform_entry.manifest_sha256 {
        return Err("release bundle manifest digest does not match the signed feed".into());
    }
    let sig_bytes = http_get_bytes(&sig_url, FEED_TIMEOUT, MAX_SIGNATURE_BYTES)?;
    let sig_hex = std::str::from_utf8(&sig_bytes)
        .map_err(|_| "release bundle signature is not UTF-8".to_string())?
        .trim();
    verify_signature(
        &verifying_key,
        &manifest_bytes,
        sig_hex,
        "release bundle manifest",
    )?;

    let manifest: BundleManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|error| format!("invalid release bundle manifest: {error}"))?;
    validate_bundle_manifest(&manifest, expected_version, setup.platform)?;

    let install_parent = setup
        .root
        .parent()
        .ok_or_else(|| "Setup install root has no parent directory".to_string())?;
    if !is_user_owned_dir(&setup.root) || !is_user_owned_dir(install_parent) {
        return Err("Setup install directory is no longer user-owned".into());
    }

    let _lock = SetupLock::acquire(install_parent, &setup.install_id)?;
    let scratch = ScratchDir::create(install_parent, &setup.install_id)?;

    let archive_url = format!("{release_base}/{}", platform_entry.archive);
    let archive_path = scratch.path().join("release.tar.gz");
    download_verified_archive(
        &archive_url,
        &archive_path,
        platform_entry.archive_size,
        &platform_entry.archive_sha256,
    )?;

    let expected_top = format!("chariox-{expected_version}-{}", setup.platform);
    let unpacked_root = scratch.path().join("unpacked");
    extract_verified_archive(&archive_path, &unpacked_root, &expected_top)?;
    let staged_bundle = unpacked_root.join(&expected_top);

    verify_extracted_bundle(&staged_bundle, &manifest)?;
    write_private_or_mode(&staged_bundle.join("manifest.json"), &manifest_bytes, 0o644)?;
    write_private_or_mode(
        &staged_bundle.join("manifest.sig"),
        sig_hex.as_bytes(),
        0o644,
    )?;
    probe_staged_kernel(&staged_bundle.join("bin/chariox-kernel"))?;
    prepare_managed_opencode_if_needed(&staged_bundle.join("bin/chariox-setup"));

    let releases_dir = setup.root.join("releases");
    let destination = releases_dir.join(&manifest_sha);
    if destination.exists() {
        verify_existing_release(&destination, &manifest_bytes, sig_hex, &verifying_key)?;
    } else {
        fs::rename(&staged_bundle, &destination)
            .map_err(|error| format!("could not place verified release: {error}"))?;
    }

    let marker_path = setup.root.join("install.json");
    let previous_install_json = read_user_regular(&marker_path, MAX_INSTALL_MARKER_BYTES)
        .ok_or_else(|| "Setup install.json could not be read".to_string())?;
    let mut marker: InstallMarker = serde_json::from_slice(&previous_install_json)
        .map_err(|error| format!("Setup install.json is invalid: {error}"))?;
    let previous_current_target = fs::read_link(setup.root.join("current"))
        .map_err(|error| format!("Setup current symlink could not be read: {error}"))?;

    let new_digest = format!("sha256:{manifest_sha}");
    marker.release_digest = new_digest;
    marker.source_commit = manifest.source_commit.clone();
    marker.source_tree = manifest.source_tree.clone();
    let updated_install_json = serde_json::to_vec(&marker)
        .map_err(|error| format!("could not encode install.json: {error}"))?;

    let new_current_target = PathBuf::from(format!("releases/{manifest_sha}"));
    atomic_flip_current(&setup.root, &new_current_target)?;
    if let Err(error) = atomic_replace_marker(&marker_path, &updated_install_json) {
        let _ = atomic_flip_current(&setup.root, &previous_current_target);
        return Err(error);
    }

    // Drop scratch & lock BEFORE hot reload exec so zero temporary entries remain in `<root>` or
    // `<installParent>` after exec replaces the process.
    drop(scratch);
    drop(_lock);

    Ok(ActivatedCharioxUpdate {
        root: setup.root.clone(),
        install_id: setup.install_id.clone(),
        previous_current_target,
        previous_install_json,
        target_program: setup.root.join("current/bin/chariox-kernel"),
    })
}

/// Atomically rolls back `<root>/current` and `<root>/install.json` if hot reload is refused.
pub fn rollback(activated: &ActivatedCharioxUpdate) -> Result<(), String> {
    let install_parent = activated
        .root
        .parent()
        .ok_or_else(|| "Setup install root has no parent directory".to_string())?;
    let _lock = SetupLock::acquire(install_parent, &activated.install_id)?;
    atomic_flip_current(&activated.root, &activated.previous_current_target)?;
    atomic_replace_marker(
        &activated.root.join("install.json"),
        &activated.previous_install_json,
    )?;
    Ok(())
}

fn fetch_verified_feed(feed_url: &str, public_key_hex: &str) -> Result<LatestReleaseFeed, String> {
    let feed_loopback = validate_feed_url(feed_url)?;
    let sig_url = signature_url_for_feed(feed_url);
    let verifying_key = decode_verifying_key(public_key_hex)?;

    let feed_bytes = http_get_bytes(feed_url, FEED_TIMEOUT, MAX_FEED_BYTES)?;
    let sig_bytes = http_get_bytes(&sig_url, FEED_TIMEOUT, MAX_SIGNATURE_BYTES)?;
    let sig_hex = std::str::from_utf8(&sig_bytes)
        .map_err(|_| "Chariox release feed signature is not UTF-8".to_string())?
        .trim();
    verify_signature(&verifying_key, &feed_bytes, sig_hex, "Chariox release feed")?;

    let feed: LatestReleaseFeed = serde_json::from_slice(&feed_bytes)
        .map_err(|error| format!("Chariox release feed is invalid JSON: {error}"))?;
    if feed.schema != FEED_SCHEMA {
        return Err(format!(
            "unexpected Chariox release feed schema `{}`",
            feed.schema
        ));
    }
    if !is_release_version(&feed.version) {
        return Err(format!(
            "invalid Chariox release version `{}`",
            feed.version
        ));
    }
    if feed.published_at.trim().is_empty() {
        return Err("Chariox release feed is missing publishedAt".to_string());
    }
    validate_release_base(&feed.release_base, feed_loopback)?;
    for (platform, entry) in &feed.platforms {
        if !matches!(
            platform.as_str(),
            "linux-x64" | "linux-arm64" | "darwin-arm64"
        ) {
            return Err(format!(
                "unsupported platform `{platform}` in Chariox release feed"
            ));
        }
        validate_relative_url_path(&entry.archive, "archive")?;
        validate_relative_url_path(&entry.manifest, "manifest")?;
        validate_relative_url_path(&entry.signature, "signature")?;
        if !is_sha256_hex(&entry.archive_sha256) || !is_sha256_hex(&entry.manifest_sha256) {
            return Err(format!(
                "invalid SHA-256 pin for `{platform}` in Chariox release feed"
            ));
        }
        if entry.archive_size == 0 || entry.archive_size > MAX_ARCHIVE_BYTES {
            return Err(format!(
                "invalid archive size for `{platform}` in Chariox release feed"
            ));
        }
    }
    Ok(feed)
}

fn validate_feed_url(url: &str) -> Result<bool, String> {
    if url.starts_with("https://") {
        return Ok(false);
    }
    if url.starts_with("http://127.0.0.1:") || url.starts_with("http://[::1]:") {
        return Ok(true);
    }
    Err("Chariox release feed URL must use https:// (or loopback http:// in tests)".into())
}

fn validate_release_base(base: &str, allow_loopback: bool) -> Result<(), String> {
    if base.contains('?') || base.contains('#') || base.contains('@') {
        return Err(
            "Chariox release base URL must not carry credentials, query or fragment".into(),
        );
    }
    if base.starts_with("https://") {
        return Ok(());
    }
    if allow_loopback
        && (base.starts_with("http://127.0.0.1:") || base.starts_with("http://[::1]:"))
    {
        return Ok(());
    }
    Err("Chariox release base URL must use https://".into())
}

fn signature_url_for_feed(feed_url: &str) -> String {
    if let Some(stem) = feed_url.strip_suffix(".json") {
        format!("{stem}.sig")
    } else {
        format!("{feed_url}.sig")
    }
}

fn validate_relative_url_path(path: &str, label: &str) -> Result<(), String> {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path.contains('?')
        || path.contains('#')
        || path.contains("://")
    {
        return Err(format!("invalid {label} path in Chariox release feed"));
    }
    if path
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(format!(
            "unsafe {label} path traversal in Chariox release feed"
        ));
    }
    Ok(())
}

fn validate_bundle_manifest(
    manifest: &BundleManifest,
    expected_version: &str,
    expected_platform: &str,
) -> Result<(), String> {
    if manifest.schema != BUNDLE_SCHEMA {
        return Err(format!(
            "unexpected bundle manifest schema `{}`",
            manifest.schema
        ));
    }
    if manifest.version != expected_version || manifest.platform != expected_platform {
        return Err("bundle manifest version or platform does not match the selection".into());
    }
    if manifest.files.is_empty() || manifest.files.len() > MAX_ARCHIVE_FILES {
        return Err("bundle manifest file list is empty or exceeds limit".into());
    }
    for required in ["bin/chariox", "bin/chariox-kernel", "bin/chariox-setup"] {
        if !manifest.files.iter().any(|entry| entry.path == required) {
            return Err(format!(
                "bundle manifest is missing required binary `{required}`"
            ));
        }
    }
    for entry in &manifest.files {
        validate_relative_url_path(&entry.path, "bundle file")?;
        if !is_sha256_hex(&entry.sha256) {
            return Err(format!("invalid SHA-256 in manifest for `{}`", entry.path));
        }
        parse_manifest_mode(&entry.mode)?;
    }
    Ok(())
}

fn http_get_bytes(url: &str, timeout: Duration, max_bytes: u64) -> Result<Vec<u8>, String> {
    let response = crate::outbound_dial::agent_builder()
        .timeout(timeout)
        .build()
        .get(url)
        .set("User-Agent", USER_AGENT)
        .call()
        .map_err(|error| format!("{url}: {error}"))?;
    let mut body = Vec::new();
    response
        .into_reader()
        .take(max_bytes + 1)
        .read_to_end(&mut body)
        .map_err(|error| format!("{url}: {error}"))?;
    if body.len() as u64 > max_bytes {
        return Err(format!("{url}: response exceeds {max_bytes} bytes"));
    }
    Ok(body)
}

fn download_verified_archive(
    url: &str,
    destination: &Path,
    expected_size: u64,
    expected_sha256: &str,
) -> Result<(), String> {
    let response = crate::outbound_dial::agent_builder()
        .timeout(DOWNLOAD_TIMEOUT)
        .build()
        .get(url)
        .set("User-Agent", USER_AGENT)
        .call()
        .map_err(|error| format!("{url}: {error}"))?;
    let mut reader = response.into_reader().take(MAX_ARCHIVE_BYTES + 1);
    let mut file = create_private_file(destination, 0o600)?;
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|error| format!("{url}: {error}"))?;
        if read == 0 {
            break;
        }
        total += read as u64;
        if total > MAX_ARCHIVE_BYTES || total > expected_size {
            return Err("release archive exceeded expected size".into());
        }
        hasher.update(&buffer[..read]);
        file.write_all(&buffer[..read])
            .map_err(|error| format!("could not write staged release archive: {error}"))?;
    }
    file.sync_all()
        .map_err(|error| format!("could not flush staged release archive: {error}"))?;
    if total != expected_size {
        return Err(format!(
            "release archive size {total} does not match signed size {expected_size}"
        ));
    }
    let actual_sha = hex_encode(&hasher.finalize());
    if actual_sha != expected_sha256 {
        return Err("release archive SHA-256 does not match the signed feed".into());
    }
    Ok(())
}

fn extract_verified_archive(
    archive_path: &Path,
    unpacked_root: &Path,
    expected_top: &str,
) -> Result<(), String> {
    create_private_dir(unpacked_root)?;
    let file = File::open(archive_path)
        .map_err(|error| format!("could not open staged release archive: {error}"))?;
    let gz = GzDecoder::new(file);
    let mut archive = tar::Archive::new(gz);
    archive.set_preserve_permissions(false);
    archive.set_preserve_ownerships(false);
    archive.set_unpack_xattrs(false);

    let mut file_count = 0usize;
    let mut total_bytes = 0u64;
    let entries = archive
        .entries()
        .map_err(|error| format!("invalid release archive: {error}"))?;
    for entry in entries {
        let mut entry = entry.map_err(|error| format!("corrupt release archive entry: {error}"))?;
        let entry_type = entry.header().entry_type();
        if entry_type.is_pax_global_extensions() || entry_type.is_pax_local_extensions() {
            continue;
        }
        let raw_path = entry
            .path()
            .map_err(|error| format!("invalid path in release archive: {error}"))?
            .into_owned();
        let clean_rel = sanitize_archive_path(&raw_path, expected_top)?;
        let target = unpacked_root.join(&clean_rel);

        if entry_type.is_dir() {
            create_dir_all_private(&target)?;
            continue;
        }
        if !entry_type.is_file() {
            return Err(format!(
                "refusing non-regular entry `{}` in release archive",
                clean_rel.display()
            ));
        }
        file_count += 1;
        if file_count > MAX_ARCHIVE_FILES {
            return Err("release archive exceeds file count limit".into());
        }
        if let Some(parent) = target.parent() {
            create_dir_all_private(parent)?;
        }
        if target.exists() {
            return Err(format!(
                "duplicate file `{}` in release archive",
                clean_rel.display()
            ));
        }
        let mut out = create_private_file(&target, 0o600)?;
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = entry
                .read(&mut buf)
                .map_err(|error| format!("failed reading release archive entry: {error}"))?;
            if n == 0 {
                break;
            }
            total_bytes += n as u64;
            if total_bytes > MAX_UNPACKED_BYTES {
                return Err("release archive exceeds unpacked size limit".into());
            }
            out.write_all(&buf[..n])
                .map_err(|error| format!("failed writing extracted release file: {error}"))?;
        }
    }

    let top_entries: Vec<_> = fs::read_dir(unpacked_root)
        .map_err(|error| format!("could not inspect extracted archive: {error}"))?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name())
        .collect();
    if top_entries.len() != 1 || top_entries[0].to_str() != Some(expected_top) {
        return Err("unexpected top-level directory layout in release archive".into());
    }
    Ok(())
}

fn sanitize_archive_path(raw: &Path, expected_top: &str) -> Result<PathBuf, String> {
    let mut parts = Vec::new();
    for component in raw.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => {
                let text = part
                    .to_str()
                    .ok_or_else(|| "non-UTF-8 path in release archive".to_string())?;
                if text.is_empty() || text.contains('\\') {
                    return Err("invalid path segment in release archive".into());
                }
                parts.push(part);
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err("refusing unsafe path traversal in release archive".into());
            }
        }
    }
    if parts.is_empty() || parts[0].to_str() != Some(expected_top) {
        return Err("release archive entry escapes versioned root directory".into());
    }
    Ok(parts.into_iter().collect())
}

fn verify_extracted_bundle(bundle_dir: &Path, manifest: &BundleManifest) -> Result<(), String> {
    let mut listed: BTreeMap<&str, &BundleFile> = manifest
        .files
        .iter()
        .map(|entry| (entry.path.as_str(), entry))
        .collect();
    let mut present = Vec::new();
    collect_relative_files(bundle_dir, bundle_dir, &mut present)?;
    for rel in present {
        if rel == "manifest.json" || rel == "manifest.sig" {
            continue;
        }
        let Some(expected) = listed.remove(rel.as_str()) else {
            return Err(format!("unsigned file `{rel}` found in release archive"));
        };
        let path = bundle_dir.join(&rel);
        let meta = fs::symlink_metadata(&path)
            .map_err(|error| format!("could not stat `{rel}`: {error}"))?;
        if !meta.is_file() || meta.file_type().is_symlink() {
            return Err(format!("release file `{rel}` is not a regular file"));
        }
        if meta.len() != expected.size {
            return Err(format!("release file `{rel}` size does not match manifest"));
        }
        let actual_sha = sha256_file(&path)?;
        if actual_sha != expected.sha256 {
            return Err(format!(
                "release file `{rel}` SHA-256 does not match manifest"
            ));
        }
        let mode = parse_manifest_mode(&expected.mode)?;
        set_mode(&path, mode & 0o755)?;
    }
    if !listed.is_empty() {
        let missing: Vec<&str> = listed.keys().copied().collect();
        return Err(format!(
            "release archive is missing listed files: {}",
            missing.join(", ")
        ));
    }
    Ok(())
}

fn verify_existing_release(
    destination: &Path,
    expected_manifest_bytes: &[u8],
    expected_sig_hex: &str,
    verifying_key: &VerifyingKey,
) -> Result<(), String> {
    let existing_manifest = fs::read(destination.join("manifest.json"))
        .map_err(|error| format!("existing release manifest unreadable: {error}"))?;
    if existing_manifest != expected_manifest_bytes {
        return Err("existing release directory does not match signed manifest".into());
    }
    let existing_sig = fs::read_to_string(destination.join("manifest.sig"))
        .map_err(|error| format!("existing release signature unreadable: {error}"))?;
    if existing_sig.trim() != expected_sig_hex {
        return Err("existing release signature does not match signed feed".into());
    }
    verify_signature(
        verifying_key,
        &existing_manifest,
        existing_sig.trim(),
        "existing release manifest",
    )?;
    let manifest: BundleManifest = serde_json::from_slice(&existing_manifest)
        .map_err(|error| format!("existing release manifest invalid: {error}"))?;
    verify_extracted_bundle(destination, &manifest)
}

fn probe_staged_kernel(binary: &Path) -> Result<(), String> {
    let mut proto_cmd = crate::process_spawn::command(binary);
    proto_cmd
        .arg("--print-local-daemon-protocol-version")
        .env_clear();
    let proto_out = capture::capture(proto_cmd, PROBE_TIMEOUT)
        .map_err(|error| format!("new Chariox kernel failed protocol check: {error:?}"))?;
    if !proto_out.status.success() {
        return Err("new Chariox kernel exited non-zero during protocol check".into());
    }
    let proto_text = String::from_utf8_lossy(&proto_out.stdout);
    let protocol = proto_text
        .trim()
        .parse::<u64>()
        .map_err(|_| "new Chariox kernel printed invalid protocol version".to_string())?;
    if protocol < MIN_SETUP_PROTOCOL {
        return Err(format!(
            "new Chariox kernel protocol {protocol} is below minimum {MIN_SETUP_PROTOCOL}"
        ));
    }

    let mut handover_cmd = crate::process_spawn::command(binary);
    handover_cmd.arg("--handover-format").env_clear();
    let handover_out = capture::capture(handover_cmd, PROBE_TIMEOUT)
        .map_err(|error| format!("new Chariox kernel failed handover check: {error:?}"))?;
    if !handover_out.status.success() {
        return Err("new Chariox kernel exited non-zero during handover check".into());
    }
    let handover_text = String::from_utf8_lossy(&handover_out.stdout);
    let format = handover_text
        .trim()
        .parse::<u32>()
        .map_err(|_| "new Chariox kernel printed invalid handover format".to_string())?;
    if format != crate::hot_reload::HANDOVER_FORMAT
        && format != crate::hot_reload::HANDOVER_FORMAT + 1
    {
        return Err(format!(
            "new Chariox kernel handover format {format} is incompatible with {}",
            crate::hot_reload::HANDOVER_FORMAT
        ));
    }
    Ok(())
}

/// Row 2344: a Setup-installed kernel updating from a release that used OpenCode 1.x prepares
/// Chariox's own pinned OpenCode 2 via the staged Setup binary before hot-reloading, without
/// touching the person's OpenCode 1.x installation or Setup's install lock.
fn prepare_managed_opencode_if_needed(setup_binary: &Path) {
    if !setup_binary.is_file() {
        return;
    }
    let needs_managed = match crate::provider::peek_opencode_executable_unlocked() {
        None => true,
        Some(path) => crate::provider::is_opencode_older_than_2(&path),
    };
    if !needs_managed {
        return;
    }
    let mut cmd = crate::process_spawn::command(setup_binary);
    cmd.arg("--prepare-opencode").env_clear();
    for key in [
        "HOME",
        "PATH",
        "TMPDIR",
        "USER",
        "LOGNAME",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "NO_PROXY",
        "http_proxy",
        "https_proxy",
        "no_proxy",
    ] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    match capture::capture(cmd, PREPARE_OPENCODE_TIMEOUT) {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            crate::logging::warn_with_fields(
                "daemon.provider_updates",
                "staged Setup could not prepare OpenCode 2 during Chariox self-update",
                serde_json::json!({
                    "exit_code": out.status.code(),
                }),
            );
        }
        Err(error) => {
            crate::logging::warn_with_fields(
                "daemon.provider_updates",
                "staged Setup failed to run --prepare-opencode during Chariox self-update",
                serde_json::json!({
                    "error": format!("{error:?}"),
                }),
            );
        }
    }
}

fn atomic_flip_current(root: &Path, target: &Path) -> Result<(), String> {
    let pending = root.join(".current-new");
    if let Ok(meta) = fs::symlink_metadata(&pending) {
        if !meta.file_type().is_symlink() {
            return Err("foreign .current-new entry in Setup install root".into());
        }
        fs::remove_file(&pending)
            .map_err(|error| format!("could not clear stale .current-new: {error}"))?;
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, &pending)
        .map_err(|error| format!("could not create .current-new symlink: {error}"))?;
    fs::rename(&pending, root.join("current"))
        .map_err(|error| format!("could not activate new Chariox release symlink: {error}"))
}

fn atomic_replace_marker(marker_path: &Path, bytes: &[u8]) -> Result<(), String> {
    let pending = marker_path.with_extension("json.new");
    if pending.exists() {
        let _ = fs::remove_file(&pending);
    }
    write_private_or_mode(&pending, bytes, 0o600)?;
    fs::rename(&pending, marker_path)
        .map_err(|error| format!("could not update install.json: {error}"))
}

fn collect_relative_files(
    root: &Path,
    current: &Path,
    out: &mut Vec<String>,
) -> Result<(), String> {
    let entries = fs::read_dir(current)
        .map_err(|error| format!("could not list `{}`: {error}", current.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("directory entry error: {error}"))?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)
            .map_err(|error| format!("stat failed for `{}`: {error}", path.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "refusing symlink `{}` in release bundle",
                path.display()
            ));
        }
        if meta.is_dir() {
            collect_relative_files(root, &path, out)?;
        } else if meta.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|_| "path escaped release root".to_string())?;
            let text = rel
                .to_str()
                .ok_or_else(|| "non-UTF-8 path in release bundle".to_string())?
                .replace('\\', "/");
            out.push(text);
        } else {
            return Err(format!(
                "refusing non-regular entry `{}` in release bundle",
                path.display()
            ));
        }
    }
    Ok(())
}

fn read_manifest_version(path: &Path) -> Option<String> {
    let bytes = read_user_regular(path, MAX_MANIFEST_BYTES)?;
    #[derive(Deserialize)]
    struct MinimalManifest {
        version: Option<String>,
    }
    let parsed: MinimalManifest = serde_json::from_slice(&bytes).ok()?;
    parsed.version.filter(|version| is_release_version(version))
}

fn decode_verifying_key(hex: &str) -> Result<VerifyingKey, String> {
    let bytes = decode_hex_fixed::<32>(hex)
        .ok_or_else(|| "release public key must be 64 lowercase hex characters".to_string())?;
    VerifyingKey::from_bytes(&bytes)
        .map_err(|_| "release public key is not a valid Ed25519 key".to_string())
}

fn verify_signature(
    key: &VerifyingKey,
    payload: &[u8],
    sig_hex: &str,
    label: &str,
) -> Result<(), String> {
    let bytes = decode_hex_fixed::<64>(sig_hex)
        .ok_or_else(|| format!("{label} signature must be 128 lowercase hex characters"))?;
    let sig = Signature::from_bytes(&bytes);
    key.verify(payload, &sig)
        .map_err(|_| format!("{label} signature verification failed"))
}

fn decode_hex_fixed<const N: usize>(hex: &str) -> Option<[u8; N]> {
    if hex.len() != N * 2 {
        return None;
    }
    let mut out = [0u8; N];
    let raw = hex.as_bytes();
    for i in 0..N {
        let hi = hex_nibble(raw[i * 2])?;
        let lo = hex_nibble(raw[i * 2 + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex_encode(&Sha256::digest(bytes))
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = File::open(path)
        .map_err(|error| format!("could not read `{}`: {error}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|error| format!("could not hash `{}`: {error}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_encode(&hasher.finalize()))
}

fn parse_manifest_mode(mode: &str) -> Result<u32, String> {
    let bytes = mode.as_bytes();
    if bytes.len() != 4
        || bytes[0] != b'0'
        || !matches!(bytes[1], b'4'..=b'7')
        || !matches!(bytes[2], b'0'..=b'7')
        || !matches!(bytes[3], b'0'..=b'7')
    {
        return Err(format!("invalid signed file mode `{mode}`"));
    }
    u32::from_str_radix(mode, 8).map_err(|_| format!("invalid signed file mode `{mode}`"))
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_sha256_digest(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(is_sha256_hex)
}

fn is_valid_install_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 48
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

fn is_release_version(version: &str) -> bool {
    super::rank(version).is_some_and(|(numbers, ..)| numbers.len() >= 2)
}

#[cfg(unix)]
fn is_user_owned_dir(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    fs::symlink_metadata(path).is_ok_and(|meta| {
        meta.is_dir()
            && !meta.file_type().is_symlink()
            && meta.uid() == unsafe { libc::geteuid() }
            && (meta.mode() & 0o022) == 0
    })
}

#[cfg(not(unix))]
fn is_user_owned_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir() && !meta.file_type().is_symlink())
}

#[cfg(unix)]
fn read_user_regular(path: &Path, max_bytes: u64) -> Option<Vec<u8>> {
    use std::os::unix::fs::MetadataExt as _;
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file()
        || meta.file_type().is_symlink()
        || meta.uid() != unsafe { libc::geteuid() }
        || (meta.mode() & 0o022) != 0
        || meta.len() > max_bytes
    {
        return None;
    }
    fs::read(path).ok()
}

#[cfg(not(unix))]
fn read_user_regular(path: &Path, max_bytes: u64) -> Option<Vec<u8>> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > max_bytes {
        return None;
    }
    fs::read(path).ok()
}

fn create_private_dir(path: &Path) -> Result<(), String> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
        .create(path)
        .map_err(|error| format!("could not create `{}`: {error}", path.display()))
}

fn create_dir_all_private(path: &Path) -> Result<(), String> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
        .create(path)
        .map_err(|error| format!("could not create `{}`: {error}", path.display()))
}

fn create_private_file(path: &Path, mode: u32) -> Result<File, String> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, mode);
    options
        .open(path)
        .map_err(|error| format!("could not create `{}`: {error}", path.display()))
}

fn write_private_or_mode(path: &Path, bytes: &[u8], mode: u32) -> Result<(), String> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, mode);
    let mut file = options
        .open(path)
        .map_err(|error| format!("could not write `{}`: {error}", path.display()))?;
    file.write_all(bytes)
        .map_err(|error| format!("could not write `{}`: {error}", path.display()))?;
    file.sync_all()
        .map_err(|error| format!("could not sync `{}`: {error}", path.display()))?;
    set_mode(path, mode)
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|error| format!("could not set mode on `{}`: {error}", path.display()))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> Result<(), String> {
    Ok(())
}

/// Exclusive Setup install lock (`<installParent>/.<installId>.lock`), matching `apps/setup/machine/remote.mjs`.
struct SetupLock {
    path: PathBuf,
}

impl SetupLock {
    fn acquire(parent: &Path, install_id: &str) -> Result<Self, String> {
        let path = parent.join(format!(".{install_id}.lock"));
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        match builder.create(&path) {
            Ok(()) => Ok(Self { path }),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                Err("another Chariox install or update is already in progress".into())
            }
            Err(error) => Err(format!("could not lock Setup install: {error}")),
        }
    }
}

impl Drop for SetupLock {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.path);
    }
}

struct ScratchDir {
    path: PathBuf,
}

impl ScratchDir {
    fn create(parent: &Path, install_id: &str) -> Result<Self, String> {
        let nonce: u64 = rand::random();
        let path = parent.join(format!(
            ".{install_id}.update-{}-{nonce:016x}",
            std::process::id()
        ));
        create_private_dir(&path)?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
#[path = "chariox_tests.rs"]
mod tests;
