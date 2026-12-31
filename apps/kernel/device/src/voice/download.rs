// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Resumable, checksum-verified downloads and safe archive extraction for voice models.
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use tar::{Archive, EntryType};

use super::catalog::{FileSpec, RuntimeKind, RuntimeSpec, VoiceSpec};
use crate::runtime::bounded_process::BoundedChildExt as _;

const CHUNK_BYTES: usize = 64 * 1024;
/// Hard ceiling on total decompressed bytes extracted from runtime archive(s).
pub const MAX_EXTRACTED_BYTES: u64 = 256 * 1024 * 1024;
const GPL_3_OR_LATER_TEXT: &str = include_str!("../../../../../LICENSES/GPL-3.0-or-later.txt");

fn download_lock(dest: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let map = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|error| error.into_inner());
    Arc::clone(
        guard
            .entry(dest.to_path_buf())
            .or_insert_with(|| Arc::new(Mutex::new(()))),
    )
}

/// Downloads `spec` into `<dest_dir>/<file>.part`, resuming with HTTP `Range`,
/// and atomically renames to `dest` only after exact byte size and SHA-256 match.
/// Serialized per destination path so concurrent callers (e.g. toggling "Hey phone" or
/// recording a voice print during download) never race on the same `.part` file.
pub fn download_file(
    spec: &FileSpec,
    dest: &Path,
    received: &AtomicU64,
    base_received: u64,
) -> Result<(), String> {
    let lock = download_lock(dest);
    let _guard = lock.lock().unwrap_or_else(|error| error.into_inner());
    if fs::metadata(dest).is_ok_and(|meta| meta.is_file() && meta.len() == spec.size_bytes)
        && file_sha256(dest).is_ok_and(|sha| sha == spec.sha256)
    {
        received.store(
            base_received.saturating_add(spec.size_bytes),
            Ordering::Relaxed,
        );
        return Ok(());
    }
    let parent = dest
        .parent()
        .ok_or_else(|| "cannot resolve destination directory for voice download".to_string())?;
    fs::create_dir_all(parent)
        .map_err(|error| format!("cannot create the voice model folder: {error}"))?;
    let partial = spec.partial_path(parent);
    let mut have = fs::metadata(&partial).map(|meta| meta.len()).unwrap_or(0);
    if have > spec.size_bytes {
        let _ = fs::remove_file(&partial);
        have = 0;
    }
    received.store(base_received + have, Ordering::Relaxed);
    if have < spec.size_bytes {
        fetch_remaining(spec, &partial, have, received, base_received)?;
    }
    let length = fs::metadata(&partial).map(|meta| meta.len()).unwrap_or(0);
    if length != spec.size_bytes || file_sha256(&partial)? != spec.sha256 {
        let _ = fs::remove_file(&partial);
        return Err(
            "The downloaded voice file did not match its checksum and was removed. Try again."
                .to_string(),
        );
    }
    fs::rename(&partial, dest).map_err(|error| format!("cannot install the voice file: {error}"))
}

fn fetch_remaining(
    spec: &FileSpec,
    partial: &Path,
    have: u64,
    received: &AtomicU64,
    base_received: u64,
) -> Result<(), String> {
    let agent = crate::outbound_dial::agent_builder()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(30))
        .build();
    let mut request = agent.get(&spec.url);
    if have > 0 {
        request = request.set("Range", &format!("bytes={have}-"));
    }
    let response = request.call().map_err(|error| {
        format!(
            "The voice download failed ({}). Check the connection and try again.",
            describe(&error)
        )
    })?;
    // A server that ignores Range responds with 200 and the complete file.
    let resumed = response.status() == 206;
    let (mut file, mut written) = if resumed {
        (
            OpenOptions::new()
                .append(true)
                .open(partial)
                .map_err(|error| format!("cannot write the voice file: {error}"))?,
            have,
        )
    } else {
        received.store(base_received, Ordering::Relaxed);
        (
            File::create(partial)
                .map_err(|error| format!("cannot write the voice file: {error}"))?,
            0,
        )
    };
    let mut body = response.into_reader();
    let mut buffer = vec![0_u8; CHUNK_BYTES];
    loop {
        let count = body.read(&mut buffer).map_err(|error| {
            format!("The voice download was interrupted ({error}). Try again to resume it.")
        })?;
        if count == 0 {
            return Ok(());
        }
        written = written.saturating_add(count as u64);
        if written > spec.size_bytes {
            drop(file);
            let _ = fs::remove_file(partial);
            return Err(
                "The downloaded voice file exceeded its expected size and was removed. Try again."
                    .to_string(),
            );
        }
        file.write_all(&buffer[..count])
            .map_err(|error| format!("cannot write the voice file: {error}"))?;
        received.fetch_add(count as u64, Ordering::Relaxed);
    }
}

fn describe(error: &ureq::Error) -> String {
    match error {
        ureq::Error::Status(code, _) => format!("HTTP {code}"),
        ureq::Error::Transport(transport) => transport.kind().to_string(),
    }
}

/// Computes the lowercase hex SHA-256 digest of a file on disk.
pub fn file_sha256(path: &Path) -> Result<String, String> {
    let mut file =
        File::open(path).map_err(|error| format!("cannot read the voice file: {error}"))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; CHUNK_BYTES];
    loop {
        let count = file
            .read(&mut buffer)
            .map_err(|error| format!("cannot read the voice file: {error}"))?;
        if count == 0 {
            return Ok(hex(&hasher.finalize()));
        }
        hasher.update(&buffer[..count]);
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Downloads, checksum-verifies, and safely extracts the out-of-process voice runtime
/// (and any companion data archive, plus GPL-3.0-or-later notice and source offer) into
/// `<dir>/runtime/`.
pub fn download_and_install_runtime(
    runtime: &RuntimeSpec,
    dir: &Path,
    received: &AtomicU64,
    mut base_received: u64,
) -> Result<(), String> {
    let archive_path = dir.join(&runtime.archive.file_name);
    download_file(&runtime.archive, &archive_path, received, base_received)?;
    base_received += runtime.archive.size_bytes;

    let extra_path = if let Some(extra) = &runtime.extra_archive {
        let path = dir.join(&extra.file_name);
        if let Err(err) = download_file(extra, &path, received, base_received) {
            let _ = fs::remove_file(&archive_path);
            return Err(err);
        }
        Some(path)
    } else {
        None
    };

    let target_dir = RuntimeSpec::runtime_dir(dir);
    let mut archives = vec![archive_path.as_path()];
    if let Some(extra) = extra_path.as_deref() {
        archives.push(extra);
    }
    let marker = runtime.installed_marker_value();
    let result = extract_runtime_archives_with_limit(
        &archives,
        &target_dir,
        Some(&marker),
        Some(runtime),
        MAX_EXTRACTED_BYTES,
    );
    let _ = fs::remove_file(&archive_path);
    if let Some(extra) = extra_path {
        let _ = fs::remove_file(&extra);
    }
    result?;
    if !runtime.executable_path(dir).is_file() {
        return Err(
            "The downloaded voice runtime archive did not contain the voice synthesis executable."
                .to_string(),
        );
    }
    if let Some(data_dir) = runtime.data_dir_path(dir) {
        if !data_dir.is_dir() {
            return Err(
                "The downloaded voice runtime archive did not contain its pronunciation data directory."
                    .to_string(),
            );
        }
    }
    Ok(())
}

/// Downloads and checksum-verifies a voice model's `.onnx` and `.onnx.json` files.
pub fn download_voice_model(
    voice: &VoiceSpec,
    dir: &Path,
    received: &AtomicU64,
    mut base_received: u64,
) -> Result<(), String> {
    let model_dest = voice.model_path(dir);
    let model_ready =
        fs::metadata(&model_dest).is_ok_and(|meta| meta.len() == voice.model.size_bytes);
    if !model_ready {
        download_file(&voice.model, &model_dest, received, base_received)?;
        base_received += voice.model.size_bytes;
    }
    let config_dest = voice.config_path(dir);
    let config_ready =
        fs::metadata(&config_dest).is_ok_and(|meta| meta.len() == voice.config.size_bytes);
    if !config_ready {
        download_file(&voice.config, &config_dest, received, base_received)?;
    }
    Ok(())
}

/// Safely extracts a `.tar.gz` archive into a staging directory and atomically installs
/// it at `target_dir`.
///
/// Rejects path traversal (`..`), absolute paths, hardlinks, symlinks escaping the
/// extracted root, device/FIFO entries, and total extracted size exceeding `MAX_EXTRACTED_BYTES`.
pub fn extract_tar_gz_safely(
    archive_path: &Path,
    target_dir: &Path,
    installed_marker_sha256: Option<&str>,
) -> Result<(), String> {
    extract_tar_gz_with_limit(
        archive_path,
        target_dir,
        installed_marker_sha256,
        MAX_EXTRACTED_BYTES,
    )
}

pub fn extract_tar_gz_with_limit(
    archive_path: &Path,
    target_dir: &Path,
    installed_marker_sha256: Option<&str>,
    max_extracted_bytes: u64,
) -> Result<(), String> {
    extract_runtime_archives_with_limit(
        &[archive_path],
        target_dir,
        installed_marker_sha256,
        None,
        max_extracted_bytes,
    )
}

/// Safely extracts a `.tar.bz2` archive into a staging directory and atomically installs
/// it at `target_dir`.
pub fn extract_tar_bz2_safely(
    archive_path: &Path,
    target_dir: &Path,
    installed_marker_sha256: Option<&str>,
) -> Result<(), String> {
    extract_runtime_archives_with_limit(
        &[archive_path],
        target_dir,
        installed_marker_sha256,
        None,
        MAX_EXTRACTED_BYTES,
    )
}

fn extract_runtime_archives_with_limit(
    archives: &[&Path],
    target_dir: &Path,
    installed_marker_sha256: Option<&str>,
    gpl_notice_runtime: Option<&RuntimeSpec>,
    max_extracted_bytes: u64,
) -> Result<(), String> {
    let parent = target_dir
        .parent()
        .ok_or_else(|| "cannot resolve runtime parent directory".to_string())?;
    fs::create_dir_all(parent)
        .map_err(|error| format!("cannot create the voice runtime folder: {error}"))?;

    let staging = parent.join(format!("runtime.staging-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&staging)
        .map_err(|error| format!("cannot create staging directory: {error}"))?;
    let mut staging_guard = DirCleanupGuard::new(staging.clone());

    let mut total_extracted: u64 = 0;
    for archive_path in archives {
        extract_one_archive_into_staging(
            archive_path,
            &staging,
            &mut total_extracted,
            max_extracted_bytes,
        )?;
    }

    if let Some(runtime) = gpl_notice_runtime {
        write_runtime_gpl_notices(&staging, runtime)?;
    }

    if let Some(sha256) = installed_marker_sha256 {
        fs::write(staging.join(".installed-sha256"), format!("{sha256}\n"))
            .map_err(|error| format!("cannot write runtime install marker: {error}"))?;
    }

    install_staging_dir(&staging, target_dir)?;
    staging_guard.disarm();
    Ok(())
}

fn write_runtime_gpl_notices(staging: &Path, runtime: &RuntimeSpec) -> Result<(), String> {
    fs::write(
        staging.join("COPYING.GPL-3.0-or-later.txt"),
        GPL_3_OR_LATER_TEXT,
    )
    .map_err(|error| format!("cannot write GPL licence notice beside voice runtime: {error}"))?;
    let offer = match runtime.kind {
        RuntimeKind::Piper => format!(
            "Out-of-process voice runtime: {id}\n\
             Components:\n\
             - rhasspy/piper 2023.11.14-2 (MIT): https://github.com/rhasspy/piper/tree/2023.11.14-2\n\
             - rhasspy/piper-phonemize (MIT): https://github.com/rhasspy/piper-phonemize\n\
             - espeak-ng and espeak-ng-data (GPL-3.0-or-later): https://github.com/rhasspy/espeak-ng and https://github.com/espeak-ng/espeak-ng\n\
             - onnxruntime (MIT): https://github.com/microsoft/onnxruntime\n\
             \n\
             Licence text: COPYING.GPL-3.0-or-later.txt in this directory.\n\
             Written offer: Corresponding source code for the GPL-3.0-or-later components\n\
             is available from the upstream source repositories above and upon written request\n\
             for at least three years from distribution (see https://github.com/charioxai/chariox).\n",
            id = runtime.id,
        ),
        RuntimeKind::SherpaOnnx => format!(
            "Out-of-process voice runtime: {id}\n\
             Components:\n\
             - k2-fsa/sherpa-onnx v1.13.8 (Apache-2.0): https://github.com/k2-fsa/sherpa-onnx/tree/v1.13.8\n\
             - espeak-ng (GPL-3.0-or-later, commit ed530aa113046142eb5115cf2fc9157854d0ffe1): https://github.com/csukuangfj/espeak-ng/archive/ed530aa113046142eb5115cf2fc9157854d0ffe1.zip\n\
             - espeak-ng-data (GPL-3.0-or-later, sha256 4135ccf82e1f40613491c0874d4945ae9e9c7840933d8e25a6f9e003d9ebf533): https://github.com/espeak-ng/espeak-ng\n\
             - piper-phonemize (MIT, commit f3ff95afc03640bc1399e113e83361192a2fafb4): https://github.com/csukuangfj/piper-phonemize/archive/f3ff95afc03640bc1399e113e83361192a2fafb4.zip\n\
             - onnxruntime (MIT): https://github.com/microsoft/onnxruntime\n\
             \n\
             Licence text: COPYING.GPL-3.0-or-later.txt in this directory.\n\
             Written offer: Corresponding source code for the GPL-3.0-or-later components\n\
             is available from the upstream source archives above and upon written request\n\
             for at least three years from distribution (see https://github.com/charioxai/chariox).\n",
            id = runtime.id,
        ),
    };
    fs::write(staging.join("THIRD_PARTY_SOURCE_OFFER.txt"), offer)
        .map_err(|error| format!("cannot write source offer beside voice runtime: {error}"))?;
    Ok(())
}

fn is_bz2_archive(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(".tar.bz2") || name.ends_with(".tbz2"))
}

fn extract_one_archive_into_staging(
    archive_path: &Path,
    staging: &Path,
    total_extracted: &mut u64,
    max_extracted_bytes: u64,
) -> Result<(), String> {
    if is_bz2_archive(archive_path) {
        let mut child = crate::process_spawn::command("bzip2")
            .arg("-dc")
            .arg("--")
            .arg(archive_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("cannot decompress bzip2 voice archive: {error}"))?;
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.bounded_wait();
            return Err("cannot read decompressed bzip2 voice archive stream".to_string());
        };
        let extract_result =
            extract_tar_reader_into_staging(stdout, staging, total_extracted, max_extracted_bytes);
        if extract_result.is_err() && child.try_wait().ok().flatten().is_none() {
            let _ = child.kill();
        }
        let status = child
            .bounded_wait()
            .map_err(|error| format!("cannot wait for bzip2 voice decompression: {error}"))?;
        extract_result?;
        if !status.success() {
            return Err("corrupt bzip2 voice archive: decompression failed".to_string());
        }
        return Ok(());
    }

    let file =
        File::open(archive_path).map_err(|error| format!("cannot open voice archive: {error}"))?;
    let decoder = GzDecoder::new(file);
    extract_tar_reader_into_staging(decoder, staging, total_extracted, max_extracted_bytes)
}

fn extract_tar_reader_into_staging<R: Read>(
    reader: R,
    staging: &Path,
    total_extracted: &mut u64,
    max_extracted_bytes: u64,
) -> Result<(), String> {
    let mut archive = Archive::new(reader);

    let entries = archive
        .entries()
        .map_err(|error| format!("cannot read voice archive: {error}"))?;
    for entry in entries {
        let mut entry =
            entry.map_err(|error| format!("corrupt entry in voice archive: {error}"))?;
        let entry_type = entry.header().entry_type();
        let raw_path = entry
            .path()
            .map_err(|error| format!("invalid path in voice archive: {error}"))?
            .into_owned();
        let rel_path = sanitize_archive_path(&raw_path)?;

        match entry_type {
            EntryType::Directory => {
                if rel_path.as_os_str().is_empty() {
                    continue;
                }
                ensure_no_symlink_ancestors(staging, &rel_path)?;
                let dest = staging.join(&rel_path);
                fs::create_dir_all(&dest)
                    .map_err(|error| format!("cannot create extracted directory: {error}"))?;
            }
            EntryType::Regular => {
                if rel_path.as_os_str().is_empty() {
                    return Err("voice archive contains a file with an empty path".to_string());
                }
                if let Some(parent_rel) = rel_path.parent() {
                    if !parent_rel.as_os_str().is_empty() {
                        ensure_no_symlink_ancestors(staging, parent_rel)?;
                        fs::create_dir_all(staging.join(parent_rel))
                            .map_err(|error| format!("cannot create parent directory: {error}"))?;
                    }
                }
                ensure_no_symlink_ancestors(staging, &rel_path)?;
                let dest = staging.join(&rel_path);
                let mut out = File::create(&dest)
                    .map_err(|error| format!("cannot create extracted file: {error}"))?;
                let mut buf = [0_u8; CHUNK_BYTES];
                loop {
                    let count = entry
                        .read(&mut buf)
                        .map_err(|error| format!("cannot decompress voice archive: {error}"))?;
                    if count == 0 {
                        break;
                    }
                    *total_extracted = total_extracted.saturating_add(count as u64);
                    if *total_extracted > max_extracted_bytes {
                        return Err(
                            "The voice archive exceeded the maximum extracted size and was rejected."
                                .to_string(),
                        );
                    }
                    out.write_all(&buf[..count])
                        .map_err(|error| format!("cannot write extracted file: {error}"))?;
                }
                apply_safe_file_permissions(&dest, entry.header().mode().ok())?;
            }
            EntryType::Symlink => {
                if rel_path.as_os_str().is_empty() {
                    return Err("voice archive contains a symlink with an empty path".to_string());
                }
                let link_target = entry
                    .link_name()
                    .map_err(|error| format!("invalid symlink target in voice archive: {error}"))?
                    .ok_or_else(|| "voice archive contains a symlink without a target".to_string())?
                    .into_owned();
                validate_relative_symlink(&rel_path, &link_target)?;
                if let Some(parent_rel) = rel_path.parent() {
                    if !parent_rel.as_os_str().is_empty() {
                        ensure_no_symlink_ancestors(staging, parent_rel)?;
                        fs::create_dir_all(staging.join(parent_rel))
                            .map_err(|error| format!("cannot create parent directory: {error}"))?;
                    }
                }
                ensure_no_symlink_ancestors(staging, &rel_path)?;
                let dest = staging.join(&rel_path);
                create_symlink(&link_target, &dest)?;
            }
            EntryType::Link => {
                return Err(
                    "voice archive contains a hardlink entry, which is not permitted".to_string(),
                );
            }
            EntryType::Char | EntryType::Block | EntryType::Fifo => {
                return Err(
                    "voice archive contains a device or FIFO entry, which is not permitted"
                        .to_string(),
                );
            }
            _ => {
                return Err(format!(
                    "voice archive contains an unsupported entry type ({entry_type:?})"
                ));
            }
        }
    }
    Ok(())
}

fn sanitize_archive_path(raw: &Path) -> Result<PathBuf, String> {
    let mut clean = PathBuf::new();
    for component in raw.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => clean.push(part),
            Component::ParentDir => {
                return Err("voice archive contains a path traversal (`..`) entry".to_string());
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err("voice archive contains an absolute path entry".to_string());
            }
        }
    }
    Ok(clean)
}

/// Validates that `link_target` is relative and its normalized path from `link_rel.parent()`
/// remains strictly inside the extracted root directory.
fn validate_relative_symlink(link_rel: &Path, link_target: &Path) -> Result<(), String> {
    if link_target.is_absolute() {
        return Err("voice archive contains a symlink pointing to an absolute path".to_string());
    }
    let mut stack: Vec<OsString> = link_rel
        .parent()
        .map(|parent| {
            parent
                .components()
                .filter_map(|component| match component {
                    Component::Normal(part) => Some(part.to_os_string()),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();

    for component in link_target.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => stack.push(part.to_os_string()),
            Component::ParentDir => {
                if stack.pop().is_none() {
                    return Err(
                        "voice archive contains a symlink escaping the target directory"
                            .to_string(),
                    );
                }
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(
                    "voice archive contains a symlink pointing to an absolute path".to_string(),
                );
            }
        }
    }
    if stack.is_empty() {
        return Err("voice archive contains a symlink pointing to the root directory".to_string());
    }
    Ok(())
}

/// Ensures no existing prefix of `rel_path` under `root` is a symlink, so extraction
/// cannot be redirected through a previously extracted symlink.
fn ensure_no_symlink_ancestors(root: &Path, rel_path: &Path) -> Result<(), String> {
    let mut current = root.to_path_buf();
    for component in rel_path.components() {
        if let Component::Normal(part) = component {
            current.push(part);
            if let Ok(meta) = fs::symlink_metadata(&current) {
                if meta.file_type().is_symlink() {
                    return Err(
                        "voice archive attempted to write through an extracted symlink".to_string(),
                    );
                }
            }
        }
    }
    Ok(())
}

fn apply_safe_file_permissions(path: &Path, mode: Option<u32>) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let executable = mode.is_some_and(|bits| bits & 0o111 != 0);
        let safe_mode = if executable { 0o755 } else { 0o644 };
        fs::set_permissions(path, fs::Permissions::from_mode(safe_mode))
            .map_err(|error| format!("cannot set permissions on extracted file: {error}"))?;
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
    Ok(())
}

fn create_symlink(target: &Path, link_path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link_path)
            .map_err(|error| format!("cannot create extracted symlink: {error}"))
    }
    #[cfg(not(unix))]
    {
        let _ = (target, link_path);
        Err("symlinks in voice runtime archives are not supported on this platform".to_string())
    }
}

fn install_staging_dir(staging: &Path, target_dir: &Path) -> Result<(), String> {
    if !target_dir.exists() {
        return fs::rename(staging, target_dir)
            .map_err(|error| format!("cannot install voice runtime directory: {error}"));
    }
    let backup = target_dir
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!("runtime.old-{}", uuid::Uuid::new_v4()));
    fs::rename(target_dir, &backup)
        .map_err(|error| format!("cannot replace existing voice runtime directory: {error}"))?;
    if let Err(error) = fs::rename(staging, target_dir) {
        let _ = fs::rename(&backup, target_dir);
        return Err(format!("cannot install voice runtime directory: {error}"));
    }
    let _ = fs::remove_dir_all(&backup);
    Ok(())
}

struct DirCleanupGuard {
    path: Option<PathBuf>,
}

impl DirCleanupGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for DirCleanupGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = fs::remove_dir_all(path);
        }
    }
}
