//! Read-only execution provenance from the existing archive/tree verifier.
//! This lease conveys immutable package bytes, not user authorization to run.
use super::unix::{digest_name, verify_tree, ExpectedTree, ReleaseStoreError, RootMode, MAGIC};
use crate::private_fs::{same_entry, Dir};
use chariox_app_package::{Declarations, ReleaseManifest, VerifiedApp};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs::File,
    io::{Read, Seek, SeekFrom},
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, ReleaseStoreError>;

mod ui_assets;

/// Held stored bytes only. The caller must verify the signature using current
/// enrolled trust, then obtain VerifiedReleaseLease from the complete tree.
pub struct StoredReleaseArchive {
    _root: Dir,
    file: File,
    digest: String,
}
impl StoredReleaseArchive {
    pub fn read_bytes(&mut self) -> Result<Vec<u8>> {
        const LIMIT: u64 = 128 * 1024 * 1024;
        let size = self.file.metadata()?.len();
        if size == 0 || size > LIMIT {
            return Err(ReleaseStoreError::ReservationExceeded);
        }
        let capacity = usize::try_from(size).map_err(|_| ReleaseStoreError::ReservationExceeded)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(capacity)
            .map_err(|_| ReleaseStoreError::ReservationExceeded)?;
        bytes.resize(capacity, 0);
        self.file.seek(SeekFrom::Start(0))?;
        self.file.read_exact(&mut bytes)?;
        if self.file.read(&mut [0_u8; 1])? != 0
            || format!("sha256:{:x}", Sha256::digest(&bytes)) != self.digest
        {
            return Err(ReleaseStoreError::ArchiveMismatch);
        }
        Ok(bytes)
    }
}
pub(super) fn stored_archive(store: &Dir, digest: &str) -> Result<StoredReleaseArchive> {
    let name = OsStr::new(digest_name(digest)?);
    let root = store.child(name)?;
    if unsafe { libc::flock(root.0.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) } != 0 {
        return Err(ReleaseStoreError::Busy);
    }
    let metadata = root.0.metadata()?;
    if metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o7777 != 0o500
        || !same_entry(store, name, &root)?
    {
        return Err(ReleaseStoreError::UnsafeEntry);
    }
    let file = root.read_file(OsStr::new("envelope.cxapp"), true)?;
    if file.metadata()?.mode() & 0o7777 != 0o400 || !same_entry(store, name, &root)? {
        return Err(ReleaseStoreError::UnsafeEntry);
    }
    Ok(StoredReleaseArchive {
        _root: root,
        file,
        digest: digest.into(),
    })
}

/// Only ReleaseStore::lease_verified can create this value. The package root
/// retains a shared lease until the native worker and every broker call drain.
/// An App, path, or mutable StagedRelease value cannot manufacture this proof.
pub struct VerifiedReleaseLease {
    _root: Dir,
    payload: Dir,
    payload_path: PathBuf,
    package_digest: String,
    manifest: ReleaseManifest,
    declarations: Declarations,
    ui_assets: ui_assets::Inventory,
    component: Option<(String, usize, String)>,
    node_entry: Option<(String, usize, String)>,
    migrations: std::collections::BTreeMap<String, (usize, String)>,
}
impl VerifiedReleaseLease {
    pub fn package_digest(&self) -> &str {
        &self.package_digest
    }
    pub fn manifest(&self) -> &ReleaseManifest {
        &self.manifest
    }
    pub fn declarations(&self) -> &Declarations {
        &self.declarations
    }
    /// Immutable, shared-locked payload directory for read-only containment mounts.
    pub fn payload_path(&self) -> &Path {
        &self.payload_path
    }

    /// Verify the Node backend entry still matches its signed size and digest
    /// inside the held release payload directory.
    pub fn verify_node_entry(&self) -> Result<(String, String)> {
        let (path, size, digest) = self
            .node_entry
            .as_ref()
            .ok_or(ReleaseStoreError::InvalidExisting)?;
        let bytes = self.read_payload_file(path, *size, digest)?;
        if std::str::from_utf8(&bytes).is_err() {
            return Err(ReleaseStoreError::InvalidExisting);
        }
        Ok((path.clone(), digest.clone()))
    }

    /// Re-read through the held directory and compare the exact signed bytes.
    /// A lease never turns a pathname into continuing executable provenance.
    pub fn verified_component(&self) -> Result<super::aot_cache::VerifiedComponent> {
        let (path, size, digest) = self
            .component
            .as_ref()
            .ok_or(ReleaseStoreError::InvalidExisting)?;
        let manifest = self
            .manifest
            .wasm()
            .ok_or(ReleaseStoreError::InvalidExisting)?;
        let world = manifest
            .world
            .as_deref()
            .ok_or(ReleaseStoreError::InvalidExisting)?;
        self.read_component(path, *size, digest, world)
    }

    /// Only signed migration entries retained by this verified lease qualify.
    pub fn verified_migration(&self, path: &str) -> Result<super::aot_cache::VerifiedComponent> {
        let (size, digest) = self
            .migrations
            .get(path)
            .ok_or(ReleaseStoreError::InvalidExisting)?;
        self.read_component(
            path,
            *size,
            digest,
            chariox_app_package::v2::MIGRATION_WORLD,
        )
    }

    /// Verify a signed Node migration script inside the held payload tree.
    pub fn verify_node_migration(&self, path: &str) -> Result<String> {
        let (size, digest) = self
            .migrations
            .get(path)
            .ok_or(ReleaseStoreError::InvalidExisting)?;
        let bytes = self.read_payload_file(path, *size, digest)?;
        if std::str::from_utf8(&bytes).is_err() {
            return Err(ReleaseStoreError::InvalidExisting);
        }
        Ok(digest.clone())
    }

    fn read_payload_file(&self, path: &str, size: usize, digest: &str) -> Result<Vec<u8>> {
        let mut directory = self.payload.child(OsStr::new("."))?;
        let mut parts = path.split('/').peekable();
        let name = loop {
            let part = parts.next().ok_or(ReleaseStoreError::UnsafeEntry)?;
            if parts.peek().is_none() {
                break part;
            }
            directory = directory.child(OsStr::new(part))?;
        };
        let file = directory.read_file(OsStr::new(name), true)?;
        if file.metadata()?.len() != size as u64 {
            return Err(ReleaseStoreError::InvalidExisting);
        }
        let mut bytes = Vec::new();
        file.take(size as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() != size || super::aot_cache::digest(&bytes) != digest {
            return Err(ReleaseStoreError::InvalidExisting);
        }
        Ok(bytes)
    }

    fn read_component(
        &self,
        path: &str,
        size: usize,
        digest: &str,
        world: &str,
    ) -> Result<super::aot_cache::VerifiedComponent> {
        let bytes = self.read_payload_file(path, size, digest)?;
        Ok(super::aot_cache::VerifiedComponent::new(
            bytes,
            digest.to_owned(),
            self.package_digest.clone(),
            world.to_owned(),
        ))
    }
}

pub(super) fn verified(
    store: &Dir,
    store_path: &Path,
    package: &impl VerifiedApp,
    archive: &[u8],
) -> Result<VerifiedReleaseLease> {
    let digest = package.package_digest();
    if digest != format!("sha256:{:x}", Sha256::digest(archive)) {
        return Err(ReleaseStoreError::ArchiveMismatch);
    }
    let name = OsStr::new(digest_name(digest)?);
    let root = store.child(name)?;
    if unsafe { libc::flock(root.0.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) } != 0 {
        return Err(ReleaseStoreError::Busy);
    }
    if !same_entry(store, name, &root)? {
        return Err(ReleaseStoreError::UnsafeEntry);
    }
    let marker = format!("{MAGIC}{digest}\n");
    let tree = ExpectedTree::new(package, archive, marker.as_bytes())?;
    verify_tree(&root, &tree, RootMode::Sealed)?;
    let payload = root.child(OsStr::new("payload"))?;
    if !same_entry(store, name, &root)? {
        return Err(ReleaseStoreError::UnsafeEntry);
    }
    let manifest = package.release_manifest();
    let component = manifest
        .wasm()
        .and_then(|manifest| manifest.runtime.wasm_component())
        .map(|component_path| {
            let (path, bytes) = package
                .files()
                .find(|(path, _)| *path == component_path)
                .ok_or(ReleaseStoreError::InvalidExisting)?;
            Ok::<_, ReleaseStoreError>((
                path.to_owned(),
                bytes.len(),
                super::aot_cache::digest(bytes),
            ))
        })
        .transpose()?;
    let node_entry = manifest
        .wasm()
        .and_then(|manifest| manifest.runtime.node_entry())
        .map(|entry_path| {
            let (path, bytes) = package
                .files()
                .find(|(path, _)| *path == entry_path)
                .ok_or(ReleaseStoreError::InvalidExisting)?;
            Ok::<_, ReleaseStoreError>((
                path.to_owned(),
                bytes.len(),
                super::aot_cache::digest(bytes),
            ))
        })
        .transpose()?;
    let migrations = manifest
        .wasm()
        .into_iter()
        .flat_map(|m| &m.migrations)
        .flat_map(|m| &m.steps)
        .map(|step| {
            let (_, bytes) = package
                .files()
                .find(|(path, _)| *path == step.entry)
                .ok_or(ReleaseStoreError::InvalidExisting)?;
            Ok((
                step.entry.clone(),
                (bytes.len(), super::aot_cache::digest(bytes)),
            ))
        })
        .collect::<Result<_>>()?;
    Ok(VerifiedReleaseLease {
        _root: root,
        payload,
        payload_path: store_path.join(name).join("payload"),
        package_digest: digest.into(),
        manifest,
        declarations: package.declarations().clone(),
        ui_assets: ui_assets::inventory(package),
        component,
        node_entry,
        migrations,
    })
}
