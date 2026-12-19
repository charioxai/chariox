use super::*;

const PUBLICATION_RECEIPT_SCHEMA_VERSION: u32 = 2;
const DIRECTORY_RECEIPT_SCHEMA_VERSION: u32 = 3;
const PUBLICATION_RECEIPT_FILE: &str = ".chariox-managed-import-receipt.json";
const RETAINED_PUBLICATION_FILE: &str = ".chariox-retained-by-project";
const MATERIALIZATION_TRANSACTION_FILE: &str = ".chariox-materialization-transaction.json";
const MATERIALIZATION_OWNERSHIP_FILE_PREFIX: &str = ".chariox-materialization-ownership-";
pub(crate) const MAX_PUBLICATION_RECEIPT_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct MaterializationIdentity {
    device: u64,
    inode: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct MaterializationTransaction {
    materialization_root: PathBuf,
    target_directories: Vec<String>,
    #[serde(default)]
    published_target_directories: Vec<String>,
    #[serde(default)]
    published_target_identities: Vec<MaterializationIdentity>,
    #[serde(default)]
    pending_target_directory: Option<String>,
    #[serde(default)]
    pending_target_identity: Option<MaterializationIdentity>,
    #[serde(default)]
    control_destination: Option<PathBuf>,
    #[serde(default)]
    control_identity: Option<MaterializationIdentity>,
    #[serde(default)]
    ownership_file: Option<PathBuf>,
    /// The materialization root is a directory of this Project that the publication created under the managed repository root.
    #[serde(default)]
    unit_root: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct MaterializationOwnership {
    publication_id: String,
    materialization_root: PathBuf,
    control_destination: PathBuf,
    control_identity: MaterializationIdentity,
    repositories: Vec<OwnedMaterialization>,
    #[serde(default)]
    unit_root: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct OwnedMaterialization {
    target_directory: String,
    identity: MaterializationIdentity,
}

pub fn import_development_context(
    request: DevelopmentContextImportRequest,
) -> Result<DevelopmentContextImportResult, DaemonError> {
    import_development_context_with_options(request, UNBOUNDED_BYTES, u64::MAX, None, None, 0)
        .map(|(result, _)| result)
}

pub(crate) fn import_development_context_with_publication(
    request: DevelopmentContextImportRequest,
    publication_id: String,
) -> Result<DevelopmentContextPublicationReceipt, DaemonError> {
    validate_publication_id(&publication_id)?;
    let (_, receipt) = import_development_context_with_options(
        request,
        UNBOUNDED_BYTES,
        u64::MAX,
        Some(publication_id),
        None,
        0,
    )?;
    receipt.ok_or_else(|| context_error("development context publication receipt is missing"))
}

/// `unit` is the place of the Project among the Projects of one transfer, which decides its materialization root.
pub(crate) fn import_development_context_with_authority(
    request: DevelopmentContextImportRequest,
    publication_id: String,
    authority: Option<&ContextImportAuthority>,
    unit: usize,
) -> Result<DevelopmentContextPublicationReceipt, DaemonError> {
    validate_publication_id(&publication_id)?;
    let (_, receipt) = import_development_context_with_options(
        request,
        UNBOUNDED_BYTES,
        u64::MAX,
        Some(publication_id),
        authority,
        unit,
    )?;
    receipt.ok_or_else(|| context_error("development publication receipt missing"))
}

pub(crate) fn recover_development_context_publication(
    request: &DevelopmentContextImportRequest,
    publication_id: &str,
) -> Result<Option<DevelopmentContextPublicationReceipt>, DaemonError> {
    validate_import_request(request)?;
    validate_publication_id(publication_id)?;
    let destination_metadata = match fs::symlink_metadata(&request.destination_root) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(context_io_error(
                "inspect published development context",
                error,
            ))
        }
    };
    if destination_metadata.file_type().is_symlink() || !destination_metadata.is_dir() {
        return Err(context_error(
            "published development context destination must be a real directory",
        ));
    }
    let canonical_destination = fs::canonicalize(&request.destination_root).map_err(|error| {
        context_io_error("resolve published development context destination", error)
    })?;
    let receipt = read_publication_receipt(&canonical_destination.join(PUBLICATION_RECEIPT_FILE))?
        .ok_or_else(|| {
            context_error("occupied development context destination has no publication receipt")
        })?;
    // A registered Project owns the repositories, so work done in them since the import is not a mismatch.
    let require_original_head = !publication_is_retained(&canonical_destination)?;
    validate_publication_receipt(
        &receipt,
        request,
        publication_id,
        &canonical_destination,
        require_original_head,
        true,
    )?;
    Ok(Some(receipt))
}

/// Test faults at the steps of retaining a copy: a restart-free stand-in for the kernel failing there.
#[cfg(test)]
pub(crate) mod retention_faults {
    use std::sync::atomic::AtomicBool;
    pub(crate) static FAIL_WRITE: AtomicBool = AtomicBool::new(false);
    pub(crate) static FAIL_RELEASE: AtomicBool = AtomicBool::new(false);
    /// Cloud rejects the completion for good, after every Project of the copy is registered.
    pub(crate) static REJECT_COMPLETION: AtomicBool = AtomicBool::new(false);
}

/// Records, before any Project is registered, that a Project may point at this publication: no cleanup removes it
/// and recovery accepts the commits made in it since. The record lives with the files, so it holds across restarts
/// for as long as they do, and a Project can never be published without it.
pub(crate) fn retain_development_context_publication(
    destination_root: &Path,
    publication_id: &str,
) -> Result<(), DaemonError> {
    validate_publication_id(publication_id)?;
    #[cfg(test)]
    if retention_faults::FAIL_WRITE.load(std::sync::atomic::Ordering::SeqCst) {
        return Err(context_error("injected retention write failure"));
    }
    let canonical_destination = retained_publication_destination(destination_root, publication_id)?;
    if publication_is_retained(&canonical_destination)? {
        return Ok(());
    }
    write_private_file(
        &canonical_destination.join(RETAINED_PUBLICATION_FILE),
        publication_id.as_bytes(),
    )?;
    sync_directory(&canonical_destination)
}

/// Lifts the record once no Project points at this publication, so that a rollback removes the files again.
pub(crate) fn release_development_context_publication(
    destination_root: &Path,
    publication_id: &str,
) -> Result<(), DaemonError> {
    validate_publication_id(publication_id)?;
    #[cfg(test)]
    if retention_faults::FAIL_RELEASE.load(std::sync::atomic::Ordering::SeqCst) {
        return Err(context_error("injected retention release failure"));
    }
    let canonical_destination = retained_publication_destination(destination_root, publication_id)?;
    match fs::remove_file(canonical_destination.join(RETAINED_PUBLICATION_FILE)) {
        Ok(()) => sync_directory(&canonical_destination),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(context_io_error(
            "release retained development context publication",
            error,
        )),
    }
}

fn retained_publication_destination(
    destination_root: &Path,
    publication_id: &str,
) -> Result<PathBuf, DaemonError> {
    let canonical_destination = fs::canonicalize(destination_root).map_err(|error| {
        context_io_error("resolve retained development context publication", error)
    })?;
    let receipt = read_publication_receipt(&canonical_destination.join(PUBLICATION_RECEIPT_FILE))?
        .ok_or_else(|| context_error("retained development context publication has no receipt"))?;
    if receipt.publication_id != publication_id {
        return Err(context_error(
            "refusing to retain a different development context publication",
        ));
    }
    Ok(canonical_destination)
}

fn publication_is_retained(canonical_destination: &Path) -> Result<bool, DaemonError> {
    match fs::symlink_metadata(canonical_destination.join(RETAINED_PUBLICATION_FILE)) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(context_io_error(
            "inspect retained development context publication",
            error,
        )),
    }
}

pub(crate) fn recover_pruned_development_context_publication(
    destination_parent: &Path,
    expected_project_id: &str,
    expected_repositories: &[DevelopmentSourceRepositoryBinding],
) -> Result<Option<DevelopmentContextPublicationReceipt>, DaemonError> {
    recover_pruned_development_context_publication_with_head_policy(
        destination_parent,
        expected_project_id,
        expected_repositories,
        true,
        true,
    )
}

pub(crate) fn recover_pruned_mutable_development_context_publication(
    destination_parent: &Path,
    expected_project_id: &str,
    expected_repositories: &[DevelopmentSourceRepositoryBinding],
) -> Result<Option<DevelopmentContextPublicationReceipt>, DaemonError> {
    recover_pruned_development_context_publication_with_head_policy(
        destination_parent,
        expected_project_id,
        expected_repositories,
        false,
        true,
    )
}

pub(crate) fn recover_pruned_development_context_publication_for_cleanup(
    destination_parent: &Path,
    expected_project_id: &str,
    expected_repositories: &[DevelopmentSourceRepositoryBinding],
) -> Result<Option<DevelopmentContextPublicationReceipt>, DaemonError> {
    recover_pruned_development_context_publication_with_head_policy(
        destination_parent,
        expected_project_id,
        expected_repositories,
        false,
        false,
    )
}

fn recover_pruned_development_context_publication_with_head_policy(
    destination_parent: &Path,
    expected_project_id: &str,
    expected_repositories: &[DevelopmentSourceRepositoryBinding],
    require_original_head: bool,
    require_repository_directories: bool,
) -> Result<Option<DevelopmentContextPublicationReceipt>, DaemonError> {
    let expected_binding_sha256s = expected_repositories
        .iter()
        .map(source_repository_binding_sha256)
        .collect::<Vec<_>>();
    let parent_metadata = match fs::symlink_metadata(destination_parent) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(context_io_error(
                "inspect managed context publication parent",
                error,
            ))
        }
    };
    if parent_metadata.file_type().is_symlink() || !parent_metadata.is_dir() {
        return Err(context_error(
            "managed context publication parent must be a real directory",
        ));
    }
    let canonical_parent = fs::canonicalize(destination_parent)
        .map_err(|error| context_io_error("resolve managed context publication parent", error))?;
    let mut entries = Vec::new();
    for entry in fs::read_dir(&canonical_parent)
        .map_err(|error| context_io_error("list managed context publications", error))?
    {
        if entries.len() == 256 {
            return Err(context_error(
                "managed context publication recovery exceeds its entry limit",
            ));
        }
        entries.push(
            entry.map_err(|error| {
                context_io_error("read managed context publication entry", error)
            })?,
        );
    }
    entries.sort_by_key(|entry| entry.file_name());

    let mut matching = None;
    for entry in entries {
        let metadata = entry
            .file_type()
            .map_err(|error| context_io_error("inspect managed context publication", error))?;
        if !metadata.is_dir() || metadata.is_symlink() {
            continue;
        }
        let Some(publication_id) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if validate_publication_id(&publication_id).is_err() {
            continue;
        }
        let destination = fs::canonicalize(entry.path())
            .map_err(|error| context_io_error("resolve managed context publication", error))?;
        if destination.parent() != Some(canonical_parent.as_path()) {
            return Err(context_error(
                "managed context publication escaped its private parent",
            ));
        }
        let receipt = read_publication_receipt(&destination.join(PUBLICATION_RECEIPT_FILE))?
            .ok_or_else(|| context_error("managed context publication receipt is missing"))?;
        if receipt.project_id != expected_project_id
            || receipt.repositories.len() != expected_repositories.len()
            || !receipt
                .repositories
                .iter()
                .zip(expected_repositories)
                .all(|(repository, expected)| repository.role == expected.role)
        {
            continue;
        }
        if ![
            PUBLICATION_RECEIPT_SCHEMA_VERSION,
            DIRECTORY_RECEIPT_SCHEMA_VERSION,
        ]
        .contains(&receipt.schema_version)
            || receipt.source_repository_binding_sha256s.len() != expected_repositories.len()
        {
            return Err(context_error(
                "legacy managed context publication lacks exact source repository bindings",
            ));
        }
        if receipt.source_repository_binding_sha256s != expected_binding_sha256s {
            continue;
        }
        let validation_request = DevelopmentContextImportRequest {
            archive_path: PathBuf::new(),
            expected_archive_sha256: receipt.archive_sha256.clone(),
            expected_project_id: expected_project_id.to_string(),
            expected_source_repositories: Some(expected_repositories.to_vec()),
            destination_root: destination.clone(),
        };
        validate_publication_receipt(
            &receipt,
            &validation_request,
            &publication_id,
            &destination,
            require_original_head,
            require_repository_directories,
        )?;
        if matching.replace(receipt).is_some() {
            return Err(context_error(
                "managed context publication recovery is ambiguous",
            ));
        }
    }
    Ok(matching)
}

/// Where the `index`-th Project of one transfer lands: the first at the destination itself, the others beside it.
pub(crate) fn development_unit_root(destination_root: &Path, index: usize) -> PathBuf {
    if index == 0 {
        return destination_root.to_path_buf();
    }
    let mut name = destination_root
        .file_name()
        .unwrap_or_default()
        .to_os_string();
    name.push(format!("-{index}"));
    destination_root.with_file_name(name)
}

/// Each Project of one transfer is its own publication, so staging and ownership proofs never collide.
pub(crate) fn development_unit_publication_id(transfer_id: &str, index: usize) -> String {
    if index == 0 {
        transfer_id.to_string()
    } else {
        format!("{transfer_id}-{index}")
    }
}

/// Removes every Project of one transfer found at its destination, for a failure that does not know how many landed.
/// Each admissible place is inspected on its own: an absent Project is no sign that a later one is absent too, because
/// an earlier pass may have removed the first and failed on the second.
pub(crate) fn cleanup_present_development_context_publications(
    destination_root: &Path,
    transfer_id: &str,
) -> Result<(), DaemonError> {
    cleanup_development_context_publications(
        destination_root,
        transfer_id,
        crate::managed_context::package::MAX_MANAGED_CONTEXT_PROJECTS,
    )
}

/// Removes the import staging of every Project a transfer may have started.
pub(crate) fn cleanup_development_context_staging_units(
    destination_root: &Path,
    transfer_id: &str,
) -> Result<(), DaemonError> {
    for index in 0..crate::managed_context::package::MAX_MANAGED_CONTEXT_PROJECTS {
        cleanup_development_context_publication_staging(
            &development_unit_root(destination_root, index),
            &development_unit_publication_id(transfer_id, index),
        )?;
    }
    Ok(())
}

/// Removes the first `count` Projects of one transfer, last first, so a copy lands whole or not at all. A place with
/// nothing in it counts as removed; every Project is tried before any failure is reported.
pub(crate) fn cleanup_development_context_publications(
    destination_root: &Path,
    transfer_id: &str,
    count: usize,
) -> Result<(), DaemonError> {
    let mut failures = Vec::new();
    for index in (0..count).rev() {
        let root = development_unit_root(destination_root, index);
        let publication_id = development_unit_publication_id(transfer_id, index);
        if let Err(error) = cleanup_development_context_publication(&root, &publication_id) {
            failures.push(error.to_string());
        }
    }
    match failures.first() {
        None => Ok(()),
        Some(first) => Err(context_error(format!(
            "{} development context publication(s) could not be removed; first failure: {first}",
            failures.len()
        ))),
    }
}

pub(crate) fn cleanup_development_context_publication(
    destination_root: &Path,
    publication_id: &str,
) -> Result<(), DaemonError> {
    validate_publication_id(publication_id)?;
    let metadata = match fs::symlink_metadata(destination_root) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(context_io_error(
                "inspect failed development context publication",
                error,
            ))
        }
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(context_error(
            "failed development context publication is not a real directory",
        ));
    }
    let canonical_destination = fs::canonicalize(destination_root).map_err(|error| {
        context_io_error("resolve failed development context publication", error)
    })?;
    let receipt = read_publication_receipt(&canonical_destination.join(PUBLICATION_RECEIPT_FILE))?
        .ok_or_else(|| {
            context_error("refusing to remove a development context publication without a receipt")
        })?;
    if receipt.publication_id != publication_id {
        return Err(context_error(
            "refusing to remove a different development context publication",
        ));
    }
    if publication_is_retained(&canonical_destination)? {
        return Ok(());
    }
    let request = DevelopmentContextImportRequest {
        archive_path: PathBuf::new(),
        expected_archive_sha256: receipt.archive_sha256.clone(),
        expected_project_id: receipt.project_id.clone(),
        expected_source_repositories: None,
        destination_root: canonical_destination.clone(),
    };
    validate_publication_receipt(
        &receipt,
        &request,
        publication_id,
        &canonical_destination,
        false,
        false,
    )?;
    let parent = canonical_destination
        .parent()
        .ok_or_else(|| context_error("failed publication has no parent"))?;
    let ownership_path = materialization_ownership_path(parent, publication_id);
    let ownership = match read_materialization_ownership(&ownership_path) {
        Ok(ownership) => ownership,
        Err(error) => {
            return Err(context_error(format!(
                "refusing to remove publication without private ownership proof: {error}"
            )))
        }
    };
    let expected_owned_repository_count = if ownership.materialization_root == canonical_destination
    {
        0
    } else {
        receipt.repositories.len()
    };
    if ownership.publication_id != publication_id
        || ownership.control_destination != canonical_destination
        || ownership.repositories.len() != expected_owned_repository_count
    {
        return Err(context_error(
            "publication ownership proof does not match the receipt",
        ));
    }
    let expected_materialization_root =
        publication_materialization_root(&receipt, &canonical_destination)?;
    if ownership.materialization_root != expected_materialization_root
        || ownership.unit_root
            && ownership.materialization_root.file_name() != canonical_destination.file_name()
    {
        return Err(context_error(
            "publication ownership proof has an unexpected materialization root",
        ));
    }
    for (repository, owned) in receipt.repositories.iter().zip(&ownership.repositories) {
        if repository.target_directory != owned.target_directory
            || repository.destination_path
                != ownership.materialization_root.join(&owned.target_directory)
        {
            return Err(context_error(
                "publication ownership proof does not match repository destinations",
            ));
        }
    }
    if directory_identity(&canonical_destination)? != ownership.control_identity {
        return Err(context_error(
            "refusing to remove a publication whose identity changed",
        ));
    }
    for owned in &ownership.repositories {
        remove_owned_directory(
            &ownership.materialization_root.join(&owned.target_directory),
            &owned.identity,
            "remove managed repository materialization",
        )?;
    }
    if ownership.unit_root {
        remove_unit_root(&ownership.materialization_root)?;
    } else if ownership.materialization_root != canonical_destination {
        sync_directory(&ownership.materialization_root)?;
    }
    remove_owned_directory(
        &canonical_destination,
        &ownership.control_identity,
        "remove failed development context publication",
    )?;
    fs::remove_file(&ownership_path)
        .map_err(|error| context_io_error("remove materialization ownership", error))?;
    #[cfg(unix)]
    {
        File::open(parent)
            .and_then(|directory| directory.sync_all())
            .map_err(|error| {
                context_io_error("sync failed development context publication parent", error)
            })?;
    }
    Ok(())
}

/// Retires a publication written before materialization ownership proofs
/// existed (any kernel before they were introduced); used by the schema <= 2
/// transfer-state migration. Those imports always materialized in place, so
/// the receipt's publication id and canonical destination are the only
/// identity they carry, and the hardened cleanup above can never accept them.
pub(crate) fn cleanup_legacy_development_context_publication(
    destination_root: &Path,
    publication_id: &str,
) -> Result<(), DaemonError> {
    validate_publication_id(publication_id)?;
    let metadata = match fs::symlink_metadata(destination_root) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(context_io_error(
                "inspect legacy development context publication",
                error,
            ))
        }
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(context_error(
            "legacy development context publication is not a real directory",
        ));
    }
    let canonical_destination = fs::canonicalize(destination_root).map_err(|error| {
        context_io_error("resolve legacy development context publication", error)
    })?;
    let receipt = read_publication_receipt(&canonical_destination.join(PUBLICATION_RECEIPT_FILE))?
        .ok_or_else(|| {
            context_error("refusing to remove a development context publication without a receipt")
        })?;
    if receipt.publication_id != publication_id || receipt.destination_root != canonical_destination
    {
        return Err(context_error(
            "refusing to remove a different development context publication",
        ));
    }
    fs::remove_dir_all(&canonical_destination).map_err(|error| {
        context_io_error("remove legacy development context publication", error)
    })?;
    #[cfg(unix)]
    if let Some(parent) = canonical_destination.parent() {
        File::open(parent)
            .and_then(|directory| directory.sync_all())
            .map_err(|error| {
                context_io_error("sync legacy development context publication parent", error)
            })?;
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn import_development_context_with_budgets(
    request: DevelopmentContextImportRequest,
    maximum_project_checkout_bytes: u64,
    maximum_project_materialized_entries: u64,
) -> Result<DevelopmentContextImportResult, DaemonError> {
    import_development_context_with_options(
        request,
        maximum_project_checkout_bytes,
        maximum_project_materialized_entries,
        None,
        None,
        0,
    )
    .map(|(result, _)| result)
}

fn checkout_room(maximum_project_checkout_bytes: u64, project_root: &Path) -> u64 {
    maximum_project_checkout_bytes.min(crate::managed_context::limits::disk_budget(project_root))
}

pub(super) fn import_development_context_with_options(
    request: DevelopmentContextImportRequest,
    maximum_project_checkout_bytes: u64,
    maximum_project_materialized_entries: u64,
    publication_id: Option<String>,
    authority: Option<&ContextImportAuthority>,
    unit: usize,
) -> Result<
    (
        DevelopmentContextImportResult,
        Option<DevelopmentContextPublicationReceipt>,
    ),
    DaemonError,
> {
    validate_import_request(&request)?;
    let destination_parent = request.destination_root.parent().ok_or_else(|| {
        context_error("development context destination must have a parent directory")
    })?;
    let destination_name = request
        .destination_root
        .file_name()
        .ok_or_else(|| context_error("development context destination must have a file name"))?;
    if destination_name.len() > 255
        || destination_name.to_str().is_none()
        || !Path::new(destination_name)
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
    {
        return Err(context_error(
            "development context destination name is invalid",
        ));
    }
    ensure_path_absent(&request.destination_root, "development context destination")?;
    fs::create_dir_all(destination_parent).map_err(|error| {
        context_io_error("create development context destination parent", error)
    })?;
    let canonical_parent = fs::canonicalize(destination_parent).map_err(|error| {
        context_io_error("resolve development context destination parent", error)
    })?;
    let control_destination_root = canonical_parent.join(destination_name);
    ensure_path_absent(&control_destination_root, "development context destination")?;
    let trusted_control_parent = if publication_id.is_some() {
        trusted_managed_control_parent()?
    } else {
        None
    };
    let managed_repository_root = if publication_id.is_some() {
        managed_materialization_root_for_control(
            &control_destination_root,
            trusted_control_parent.as_deref(),
        )?
    } else {
        None
    };
    let materialization_root = match &managed_repository_root {
        Some(repository_root) => {
            managed_unit_materialization_root(repository_root, &control_destination_root, unit)
        }
        None => control_destination_root.clone(),
    };
    let unit_root = managed_repository_root
        .as_deref()
        .is_some_and(|repository_root| materialization_root != repository_root);
    if let Some(repository_root) = &managed_repository_root {
        validate_real_directory(repository_root, "managed repository root")?;
    }
    if unit_root {
        preflight_managed_repository_path(&materialization_root)?;
        ensure_path_absent(&materialization_root, "managed Project directory")?;
    }
    let transaction_root = if materialization_root == control_destination_root {
        canonical_parent.clone()
    } else {
        materialization_root.clone()
    };

    let staging_root = match publication_id.as_deref() {
        Some(publication_id) => {
            create_publication_staging_directory(&canonical_parent, publication_id)?
        }
        None => create_unique_private_directory(&canonical_parent, ".tmp-chariox-context-import")?,
    };
    let ownership_path = publication_id
        .as_deref()
        .map(|publication_id| materialization_ownership_path(&canonical_parent, publication_id));
    let mut cleanup = ImportCleanup::new(staging_root.clone(), ownership_path.clone());
    let archive_snapshot = staging_root.join("archive.snapshot.tar.gz");
    let (archive_file, _, archive_sha256) =
        snapshot_and_hash_archive(&request.archive_path, &archive_snapshot)?;
    if archive_sha256 != request.expected_archive_sha256.to_ascii_lowercase() {
        return Err(context_error(
            "development context archive digest does not match the expected digest",
        ));
    }
    let artifacts_root = staging_root.join("artifacts");
    let project_root = staging_root.join("project");
    create_private_directory(&artifacts_root)?;
    create_private_directory(&project_root)?;

    let manifest = extract_and_verify_archive(
        archive_file,
        &request.expected_project_id,
        request.expected_source_repositories.as_deref(),
        &artifacts_root,
    )?;
    if publication_id.is_some() {
        for repository in &manifest.repositories {
            super::export::validate_repository_basename(&repository.target_directory)?;
            if materialization_root != control_destination_root {
                let destination = materialization_root.join(&repository.target_directory);
                preflight_managed_repository_path(&destination)?;
                ensure_path_absent(&destination, "managed repository destination")?;
            }
        }
    }
    let materialization_artifacts =
        vault_artifacts::restore(&manifest, &artifacts_root, &project_root, authority)?;
    let mut imported = Vec::with_capacity(manifest.repositories.len());
    let mut checkout_bytes = 0_u64;
    let mut materialized_entries = 0_u64;
    for repository in &manifest.repositories {
        let repository_root = project_root.join(&repository.target_directory);
        // Measured now: the archive snapshot, artifacts and earlier clones already use the volume.
        let remaining_bytes = checkout_room(maximum_project_checkout_bytes, &project_root)
            .saturating_sub(checkout_bytes);
        let remaining_entries =
            maximum_project_materialized_entries.saturating_sub(materialized_entries);
        let estimate = prepare_repository(
            repository,
            &materialization_artifacts,
            &repository_root,
            remaining_bytes,
            remaining_entries,
        )?;
        checkout_bytes = checkout_bytes.saturating_add(estimate.checkout_bytes);
        materialized_entries = materialized_entries.saturating_add(estimate.materialized_entries);
        imported.push(DevelopmentImportedRepository {
            workspace_kind: repository.workspace_kind,
            repository_id: repository.repository_id.clone(),
            role: repository.role,
            target_directory: repository.target_directory.clone(),
            destination_path: materialization_root.join(&repository.target_directory),
            head_sha: repository.head_sha.clone(),
        });
    }
    // Every clone is on disk now; the pending checkouts must still fit what is left.
    let room = checkout_room(maximum_project_checkout_bytes, &project_root);
    if checkout_bytes > room {
        return Err(context_error(
            crate::managed_context::limits::disk_shortage(
                "development context checkout",
                &project_root,
                checkout_bytes,
                room,
            ),
        ));
    }
    for repository in &manifest.repositories {
        materialize_prepared_repository(
            repository,
            &materialization_artifacts,
            &project_root.join(&repository.target_directory),
        )?;
    }
    if materialization_artifacts != artifacts_root {
        fs::remove_dir_all(&materialization_artifacts)
            .map_err(|_| context_error("remove workspace Vault transfer artifacts"))?;
    }
    let primary_repository_id = imported
        .iter()
        .find(|repository| repository.role == DevelopmentRepositoryRole::Primary)
        .map(|repository| repository.repository_id.clone())
        .ok_or_else(|| context_error("imported context has no primary repository"))?;
    let result = DevelopmentContextImportResult {
        manifest,
        destination_root: control_destination_root.clone(),
        primary_repository_id,
        repositories: imported,
    };
    let publication_receipt =
        publication_id
            .as_ref()
            .map(|publication_id| DevelopmentContextPublicationReceipt {
                schema_version: if result
                    .repositories
                    .iter()
                    .any(|repository| !repository.workspace_kind.is_git())
                {
                    DIRECTORY_RECEIPT_SCHEMA_VERSION
                } else {
                    PUBLICATION_RECEIPT_SCHEMA_VERSION
                },
                publication_id: publication_id.clone(),
                archive_sha256: request.expected_archive_sha256.to_ascii_lowercase(),
                project_id: request.expected_project_id.clone(),
                project_name: result.manifest.project_name.clone(),
                destination_root: control_destination_root.clone(),
                primary_repository_id: result.primary_repository_id.clone(),
                source_repository_binding_sha256s: result
                    .manifest
                    .repositories
                    .iter()
                    .map(|repository| repository.source_binding_sha256.clone())
                    .collect(),
                repositories: result.repositories.clone(),
            });
    if let Some(receipt) = &publication_receipt {
        let bytes = serde_json::to_vec(receipt)
            .map_err(|error| context_error(format!("serialize import receipt: {error}")))?;
        if bytes.len() > MAX_PUBLICATION_RECEIPT_BYTES {
            return Err(context_error(
                "development context publication receipt exceeds its size limit",
            ));
        }
        write_private_file(&project_root.join(PUBLICATION_RECEIPT_FILE), &bytes)?;
    }
    fs::remove_dir_all(&artifacts_root)
        .map_err(|error| context_io_error("remove imported context artifacts", error))?;
    if publication_id.is_some() {
        write_materialization_transaction(
            &staging_root,
            &transaction_root,
            &result.manifest.repositories,
            Some(&control_destination_root),
            ownership_path.clone(),
            unit_root,
        )?;
    }
    let mut published_materializations = Vec::new();
    if materialization_root != control_destination_root {
        if unit_root {
            if let Err(error) = create_private_directory(&materialization_root).and_then(|()| {
                sync_directory(
                    materialization_root
                        .parent()
                        .unwrap_or(&materialization_root),
                )
            }) {
                return Err(import_failure_with_rollback(error, &staging_root));
            }
        }
        for repository in &result.manifest.repositories {
            let source = project_root.join(&repository.target_directory);
            let destination = materialization_root.join(&repository.target_directory);
            let identity = match directory_identity(&source) {
                Ok(identity) => identity,
                Err(error) => return Err(import_failure_with_rollback(error, &staging_root)),
            };
            let pending = OwnedMaterialization {
                target_directory: repository.target_directory.clone(),
                identity,
            };
            if let Err(error) = update_materialization_transaction(
                &staging_root,
                &transaction_root,
                &result.manifest.repositories,
                &published_materializations,
                Some(&pending),
                Some(&control_destination_root),
                None,
                ownership_path.as_deref(),
                unit_root,
            ) {
                return Err(import_failure_with_rollback(error, &staging_root));
            }
            if let Err(error) = publish_directory_no_clobber(&source, &destination) {
                return Err(import_failure_with_rollback(error, &staging_root));
            }
            published_materializations.push(pending);
            if let Err(error) = update_materialization_transaction(
                &staging_root,
                &transaction_root,
                &result.manifest.repositories,
                &published_materializations,
                None,
                Some(&control_destination_root),
                None,
                ownership_path.as_deref(),
                unit_root,
            ) {
                return Err(import_failure_with_rollback(error, &staging_root));
            }
        }
        if let Err(error) = sync_directory(&materialization_root) {
            return Err(import_failure_with_rollback(error, &staging_root));
        }
    }
    let control_identity = match directory_identity(&project_root) {
        Ok(identity) => identity,
        Err(error) => {
            return Err(import_failure_with_rollback(error, &staging_root));
        }
    };
    if let Some(publication_id) = publication_id.as_deref() {
        let ownership = MaterializationOwnership {
            publication_id: publication_id.to_string(),
            materialization_root: materialization_root.clone(),
            control_destination: control_destination_root.clone(),
            control_identity: control_identity.clone(),
            repositories: published_materializations.clone(),
            unit_root,
        };
        let Some(ownership_path) = ownership_path.as_deref() else {
            return Err(import_failure_with_rollback(
                context_error("managed publication ownership path is missing"),
                &staging_root,
            ));
        };
        if let Err(error) = write_materialization_ownership(ownership_path, &ownership) {
            return Err(import_failure_with_rollback(error, &staging_root));
        }
        if let Err(error) = update_materialization_transaction(
            &staging_root,
            &transaction_root,
            &result.manifest.repositories,
            &published_materializations,
            None,
            Some(&control_destination_root),
            Some(&control_identity),
            Some(ownership_path),
            unit_root,
        ) {
            return Err(import_failure_with_rollback(error, &staging_root));
        }
        if let Err(error) = sync_directory(&canonical_parent) {
            return Err(import_failure_with_rollback(error, &staging_root));
        }
    }
    if let Err(error) = sync_directory(&project_root) {
        return Err(import_failure_with_rollback(error, &staging_root));
    }
    if let Err(error) = publish_directory_no_clobber(&project_root, &control_destination_root) {
        return Err(import_failure_with_rollback(error, &staging_root));
    }
    if let Err(error) = sync_directory(&canonical_parent) {
        return Err(import_failure_with_rollback(error, &staging_root));
    }
    cleanup.commit();
    drop(cleanup);

    Ok((result, publication_receipt))
}

pub(super) fn managed_materialization_root_for_control(
    control_destination: &Path,
    trusted_control_parent: Option<&Path>,
) -> Result<Option<PathBuf>, DaemonError> {
    let Some(trusted_control_parent) = trusted_control_parent else {
        return Ok(None);
    };
    let Some(control_parent) = control_destination.parent() else {
        return Err(context_error("managed context control root has no parent"));
    };
    if control_parent != trusted_control_parent {
        return Ok(None);
    }
    let root = crate::managed_bootstrap::managed_repository_root_from_env()?;
    validate_real_directory(&root, "managed repository root")?;
    let canonical = fs::canonicalize(&root)
        .map_err(|error| context_io_error("resolve managed repository root", error))?;
    preflight_managed_repository_path(&canonical)?;
    // Path 1 keeps control state in the protected CHARIOX_HOME below its
    // repository root (/home/chariox/.chariox); repositories never land there.
    let control_in_protected_home = kernel_chariox_home().is_some_and(|home| {
        control_destination.starts_with(&home) && !canonical.starts_with(&home)
    });
    if canonical == control_destination
        || control_destination.starts_with(&canonical) && !control_in_protected_home
        || canonical.starts_with(
            control_destination
                .parent()
                .ok_or_else(|| context_error("managed context control root has no parent"))?,
        )
    {
        return Err(context_error(
            "managed repository root must remain separate from managed context control state",
        ));
    }
    Ok(Some(canonical))
}

/// The first Project of a transfer lands in the managed repository root itself; each later one in a directory of
/// its own below it, named like its control directory, so repositories of the same name never meet.
fn managed_unit_materialization_root(
    repository_root: &Path,
    control_destination: &Path,
    unit: usize,
) -> PathBuf {
    match (unit, control_destination.file_name()) {
        (1.., Some(name)) => repository_root.join(name),
        _ => repository_root.to_path_buf(),
    }
}

/// Removes the directory a publication created for its Project, which holds nothing once its repositories are out.
fn remove_unit_root(unit_root: &Path) -> Result<(), DaemonError> {
    match fs::remove_dir(unit_root) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(context_io_error("remove managed Project directory", error)),
    }
    match unit_root.parent() {
        Some(parent) => sync_directory(parent),
        None => Ok(()),
    }
}

fn preflight_managed_repository_path(path: &Path) -> Result<(), DaemonError> {
    crate::git_worktree_placement::preflight_managed_repository_root(path).map_err(|error| {
        match error {
            DaemonError::LocalTransport { message, .. } => context_error(message),
            other => context_error(other.to_string()),
        }
    })
}

static TRANSFER_WORKSPACES_PARENT: std::sync::RwLock<Option<PathBuf>> =
    std::sync::RwLock::new(None);

/// The kernel registers where its managed-context transfers publish (the
/// parent the transfer bridge derives from its durable state path).
pub(crate) fn register_transfer_workspaces_parent(parent: PathBuf) {
    *TRANSFER_WORKSPACES_PARENT
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(parent);
}

fn kernel_chariox_home() -> Option<PathBuf> {
    std::env::var_os("CHARIOX_HOME").and_then(|home| fs::canonicalize(home).ok())
}

pub(super) fn trusted_managed_control_parent() -> Result<Option<PathBuf>, DaemonError> {
    let Some(raw) = std::env::var_os("CHARIOX_PUBLICATION_CONTROL_STATE_DIR") else {
        return path1_control_parent();
    };
    if raw.is_empty() {
        return Err(context_error(
            "managed publication control state root must not be empty",
        ));
    }
    let configured_root = PathBuf::from(raw);
    if !configured_root.is_absolute() {
        return Err(context_error(
            "managed publication control state root must be absolute",
        ));
    }
    let canonical_root = fs::canonicalize(&configured_root).map_err(|error| {
        context_io_error("resolve managed publication control state root", error)
    })?;
    let control_parent = canonical_root.join("managed-context-workspaces");
    validate_real_directory(
        &control_parent,
        "managed publication control workspace root",
    )?;
    fs::canonicalize(&control_parent)
        .map(Some)
        .map_err(|error| {
            context_io_error("resolve managed publication control workspace root", error)
        })
}

/// Path 1 has no publication control root: the kernel's registered transfer
/// workspaces are the trusted control parent, so a copied repository lands in
/// the managed repository root as on a shared host.
fn path1_control_parent() -> Result<Option<PathBuf>, DaemonError> {
    if !matches!(
        crate::managed_bootstrap::managed_provider_topology(),
        Ok(crate::managed_bootstrap::ManagedProviderTopology::Path1)
    ) {
        return Ok(None);
    }
    let Some(parent) = TRANSFER_WORKSPACES_PARENT
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
    else {
        return Ok(None);
    };
    if !parent.exists() {
        return Ok(None);
    }
    validate_real_directory(&parent, "managed context workspace root")?;
    fs::canonicalize(&parent)
        .map(Some)
        .map_err(|error| context_io_error("resolve managed context workspace root", error))
}

fn validate_real_directory(path: &Path, label: &str) -> Result<(), DaemonError> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| context_io_error("inspect managed materialization root", error))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(context_error(format!("{label} must be a real directory")));
    }
    Ok(())
}

fn write_materialization_transaction(
    staging_root: &Path,
    materialization_root: &Path,
    repositories: &[DevelopmentRepositoryManifest],
    control_destination: Option<&Path>,
    ownership_file: Option<PathBuf>,
    unit_root: bool,
) -> Result<(), DaemonError> {
    let transaction = MaterializationTransaction {
        materialization_root: materialization_root.to_path_buf(),
        target_directories: repositories
            .iter()
            .map(|repository| repository.target_directory.clone())
            .collect(),
        published_target_directories: Vec::new(),
        published_target_identities: Vec::new(),
        pending_target_directory: None,
        pending_target_identity: None,
        control_destination: control_destination.map(Path::to_path_buf),
        control_identity: None,
        ownership_file,
        unit_root,
    };
    write_materialization_transaction_value(staging_root, &transaction)
}

#[allow(
    clippy::too_many_arguments,
    reason = "Preserve the existing update_materialization_transaction operation signature and explicit context arguments"
)]
fn update_materialization_transaction(
    staging_root: &Path,
    materialization_root: &Path,
    repositories: &[DevelopmentRepositoryManifest],
    published_materializations: &[OwnedMaterialization],
    pending_materialization: Option<&OwnedMaterialization>,
    control_destination: Option<&Path>,
    control_identity: Option<&MaterializationIdentity>,
    ownership_file: Option<&Path>,
    unit_root: bool,
) -> Result<(), DaemonError> {
    let transaction = MaterializationTransaction {
        materialization_root: materialization_root.to_path_buf(),
        target_directories: repositories
            .iter()
            .map(|repository| repository.target_directory.clone())
            .collect(),
        published_target_directories: published_materializations
            .iter()
            .map(|materialization| materialization.target_directory.clone())
            .collect(),
        published_target_identities: published_materializations
            .iter()
            .map(|materialization| materialization.identity.clone())
            .collect(),
        pending_target_directory: pending_materialization
            .map(|materialization| materialization.target_directory.clone()),
        pending_target_identity: pending_materialization
            .map(|materialization| materialization.identity.clone()),
        control_destination: control_destination.map(Path::to_path_buf),
        control_identity: control_identity.cloned(),
        ownership_file: ownership_file.map(Path::to_path_buf),
        unit_root,
    };
    write_materialization_transaction_value(staging_root, &transaction)
}

fn write_materialization_transaction_value(
    staging_root: &Path,
    transaction: &MaterializationTransaction,
) -> Result<(), DaemonError> {
    let bytes = serde_json::to_vec(transaction).map_err(|error| {
        context_error(format!("serialize materialization transaction: {error}"))
    })?;
    crate::config::write_private_file(&staging_root.join(MATERIALIZATION_TRANSACTION_FILE), &bytes)
        .map_err(|error| context_io_error("persist materialization transaction", error))?;
    sync_directory(staging_root)
}

fn import_failure_with_rollback(primary: DaemonError, staging_root: &Path) -> DaemonError {
    match cleanup_materialization_transaction(staging_root) {
        Ok(()) => primary,
        Err(cleanup) => context_error(format!(
            "{primary}; managed materialization rollback failed: {cleanup}"
        )),
    }
}

fn rollback_materializations(
    materialization_root: &Path,
    materializations: &[OwnedMaterialization],
) -> Result<(), DaemonError> {
    let mut first_error = None;
    for materialization in materializations.iter().rev() {
        if let Err(error) = remove_owned_directory(
            &materialization_root.join(&materialization.target_directory),
            &materialization.identity,
            "roll back materialized repository",
        ) {
            first_error.get_or_insert(error);
        }
    }
    first_error.map_or(Ok(()), Err)
}

fn directory_identity(path: &Path) -> Result<MaterializationIdentity, DaemonError> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| context_io_error("inspect managed directory identity", error))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(context_error(
            "managed materialization identity must refer to a real directory",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(MaterializationIdentity {
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        Err(context_error(
            "managed materialization identity is unsupported on this platform",
        ))
    }
}

fn remove_owned_directory(
    path: &Path,
    expected: &MaterializationIdentity,
    operation: &'static str,
) -> Result<(), DaemonError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(context_io_error("inspect owned directory", error)),
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(context_error(
            "refusing to remove a replaced managed directory",
        ));
    }
    let actual = directory_identity(path)?;
    if &actual != expected {
        return Err(context_error(
            "refusing to remove a managed directory whose identity changed",
        ));
    }
    let parent = path
        .parent()
        .ok_or_else(|| context_error("owned managed directory has no parent"))?;
    let quarantine = next_materialization_quarantine_path(parent);
    publish_directory_no_clobber(path, &quarantine)?;
    let quarantined_identity = match directory_identity(&quarantine) {
        Ok(identity) => identity,
        Err(error) => {
            if let Err(restore_error) = restore_quarantined_directory(&quarantine, path) {
                return Err(context_error(format!(
                    "{error}; restoring cleanup quarantine failed: {restore_error}"
                )));
            }
            return Err(error);
        }
    };
    if &quarantined_identity != expected {
        restore_quarantined_directory(&quarantine, path)?;
        return Err(context_error(
            "refusing to remove a replaced managed directory",
        ));
    }
    fs::remove_dir_all(&quarantine).map_err(|error| context_io_error(operation, error))
}

fn restore_quarantined_directory(quarantine: &Path, original: &Path) -> Result<(), DaemonError> {
    match fs::symlink_metadata(original) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            publish_directory_no_clobber(quarantine, original)
        }
        Err(error) => Err(context_io_error(
            "inspect cleanup quarantine destination",
            error,
        )),
    }
}

fn next_materialization_quarantine_path(parent: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_QUARANTINE_ID: AtomicU64 = AtomicU64::new(1);
    parent.join(format!(
        ".chariox-materialization-quarantine-{}-{}",
        std::process::id(),
        NEXT_QUARANTINE_ID.fetch_add(1, Ordering::Relaxed)
    ))
}

fn materialization_ownership_path(parent: &Path, publication_id: &str) -> PathBuf {
    parent.join(format!(
        "{MATERIALIZATION_OWNERSHIP_FILE_PREFIX}{publication_id}.json"
    ))
}

fn write_materialization_ownership(
    path: &Path,
    ownership: &MaterializationOwnership,
) -> Result<(), DaemonError> {
    let bytes = serde_json::to_vec(ownership)
        .map_err(|error| context_error(format!("serialize materialization ownership: {error}")))?;
    if bytes.len() > MAX_PUBLICATION_RECEIPT_BYTES {
        return Err(context_error(
            "materialization ownership exceeds its size limit",
        ));
    }
    crate::config::write_private_file(path, &bytes)
        .map_err(|error| context_io_error("persist materialization ownership", error))?;
    Ok(())
}

fn read_materialization_ownership(path: &Path) -> Result<MaterializationOwnership, DaemonError> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK);
    }
    let file = options
        .open(path)
        .map_err(|error| context_io_error("open materialization ownership", error))?;
    let metadata = file
        .metadata()
        .map_err(|error| context_io_error("inspect materialization ownership", error))?;
    if !metadata.is_file() || metadata.len() > MAX_PUBLICATION_RECEIPT_BYTES as u64 {
        return Err(context_error(
            "materialization ownership must be a bounded regular file",
        ));
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_PUBLICATION_RECEIPT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| context_io_error("read materialization ownership", error))?;
    if bytes.len() > MAX_PUBLICATION_RECEIPT_BYTES {
        return Err(context_error(
            "materialization ownership exceeds its size limit",
        ));
    }
    serde_json::from_slice(&bytes)
        .map_err(|_| context_error("materialization ownership is invalid"))
}

fn publication_materialization_root(
    receipt: &DevelopmentContextPublicationReceipt,
    control_destination: &Path,
) -> Result<PathBuf, DaemonError> {
    if receipt.destination_root != control_destination {
        return Err(context_error(
            "managed context publication control root does not match its receipt",
        ));
    }
    if receipt.repositories.iter().all(|repository| {
        super::export::validate_repository_basename(&repository.target_directory).is_ok()
            && repository.destination_path == control_destination.join(&repository.target_directory)
    }) {
        return Ok(control_destination.to_path_buf());
    }
    let trusted_control_parent = trusted_managed_control_parent()?;
    let Some(repository_root) = managed_materialization_root_for_control(
        control_destination,
        trusted_control_parent.as_deref(),
    )?
    else {
        return Err(context_error(
            "managed context publication materialization root is unavailable",
        ));
    };
    for unit in [0, 1] {
        let configured =
            managed_unit_materialization_root(&repository_root, control_destination, unit);
        if receipt.repositories.iter().all(|repository| {
            super::export::validate_repository_basename(&repository.target_directory).is_ok()
                && repository.destination_path == configured.join(&repository.target_directory)
        }) {
            for repository in &receipt.repositories {
                preflight_managed_repository_path(&repository.destination_path)?;
            }
            return Ok(configured);
        }
    }
    Err(context_error(
        "managed context publication materialization root does not match the trusted user workspace root",
    ))
}

pub(super) fn snapshot_and_hash_archive(
    path: &Path,
    snapshot_path: &Path,
) -> Result<(File, u64, String), DaemonError> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| context_io_error("inspect development context archive", error))?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(context_error(
            "development context archive must be a regular file and cannot be a symlink",
        ));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let mut source = options
        .open(path)
        .map_err(|error| context_io_error("open development context archive", error))?;
    let opened_metadata = source
        .metadata()
        .map_err(|error| context_io_error("inspect opened development context archive", error))?;
    if !opened_metadata.is_file() {
        return Err(context_error(
            "development context archive must remain a regular file",
        ));
    }
    let declared_bytes = opened_metadata.len();
    let room = crate::managed_context::limits::disk_budget(snapshot_path);
    if declared_bytes > room {
        return Err(context_error(
            crate::managed_context::limits::disk_shortage(
                "development context archive",
                snapshot_path,
                declared_bytes,
                room,
            ),
        ));
    }
    let mut snapshot = private_create_new(snapshot_path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    let mut hashed_bytes = 0_u64;
    let mut bounded = (&mut source).take(declared_bytes.saturating_add(1));
    loop {
        let read = bounded
            .read(&mut buffer)
            .map_err(|error| context_io_error("hash development context archive", error))?;
        if read == 0 {
            break;
        }
        hashed_bytes = hashed_bytes.saturating_add(read as u64);
        hasher.update(&buffer[..read]);
        snapshot
            .write_all(&buffer[..read])
            .map_err(|error| context_io_error("snapshot development context archive", error))?;
    }
    if hashed_bytes > declared_bytes {
        return Err(context_error(format!(
            "development context archive grew beyond its {declared_bytes} bytes while hashing"
        )));
    }
    snapshot
        .sync_all()
        .map_err(|error| context_io_error("sync development context archive snapshot", error))?;
    drop(snapshot);
    let snapshot = File::open(snapshot_path)
        .map_err(|error| context_io_error("open development context archive snapshot", error))?;
    Ok((snapshot, hashed_bytes, format!("{:x}", hasher.finalize())))
}

fn validate_import_request(request: &DevelopmentContextImportRequest) -> Result<(), DaemonError> {
    if request.expected_project_id.trim().is_empty()
        || request.expected_project_id.len() > MAX_CONTEXT_IDENTIFIER_BYTES
    {
        return Err(context_error(
            "expected development context project id is invalid",
        ));
    }
    if request.expected_archive_sha256.len() != 64
        || !request
            .expected_archive_sha256
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(context_error(
            "expected development context archive digest must be SHA-256",
        ));
    }
    Ok(())
}

fn validate_publication_id(publication_id: &str) -> Result<(), DaemonError> {
    if publication_id.is_empty()
        || publication_id.len() > 128
        || !publication_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(context_error(
            "development context publication id is invalid",
        ));
    }
    Ok(())
}

pub(crate) fn cleanup_development_context_publication_staging(
    destination_root: &Path,
    publication_id: &str,
) -> Result<(), DaemonError> {
    validate_publication_id(publication_id)?;
    let parent = destination_root.parent().ok_or_else(|| {
        context_error("development context publication destination has no parent")
    })?;
    let canonical_parent = match fs::canonicalize(parent) {
        Ok(parent) => parent,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(context_io_error(
                "resolve publication import staging parent",
                error,
            ))
        }
    };
    if canonical_parent != parent {
        return Err(context_error(
            "development context publication staging parent binding changed",
        ));
    }
    remove_publication_staging_directory(&publication_staging_path(
        &canonical_parent,
        publication_id,
    ))
}

fn create_publication_staging_directory(
    canonical_parent: &Path,
    publication_id: &str,
) -> Result<PathBuf, DaemonError> {
    let staging = publication_staging_path(canonical_parent, publication_id);
    remove_publication_staging_directory(&staging)?;
    fs::create_dir(&staging)
        .map_err(|error| context_io_error("create publication import staging", error))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&staging, fs::Permissions::from_mode(0o700))
            .map_err(|error| context_io_error("secure publication import staging", error))?;
    }
    sync_directory(canonical_parent)?;
    Ok(staging)
}

fn publication_staging_path(parent: &Path, publication_id: &str) -> PathBuf {
    parent.join(format!(
        ".tmp-chariox-context-import-{publication_id}.staging"
    ))
}

fn remove_publication_staging_directory(path: &Path) -> Result<(), DaemonError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(context_io_error(
                "inspect publication import staging",
                error,
            ))
        }
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(context_error(
            "publication import staging must be a real directory",
        ));
    }
    cleanup_materialization_transaction(path)?;
    fs::remove_dir_all(path)
        .map_err(|error| context_io_error("remove publication import staging", error))?;
    if let Some(parent) = path.parent() {
        sync_directory(parent)?;
    }
    Ok(())
}

fn cleanup_materialization_transaction(staging_root: &Path) -> Result<(), DaemonError> {
    let marker = staging_root.join(MATERIALIZATION_TRANSACTION_FILE);
    let bytes = match fs::read(&marker) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(context_io_error("read materialization transaction", error)),
    };
    if bytes.len() > MAX_PUBLICATION_RECEIPT_BYTES {
        return Err(context_error(
            "materialization transaction exceeds its size limit",
        ));
    }
    let transaction: MaterializationTransaction = serde_json::from_slice(&bytes)
        .map_err(|_| context_error("materialization transaction is invalid"))?;
    // A Project directory the publication had not created yet leaves nothing to take back from it.
    match fs::symlink_metadata(&transaction.materialization_root) {
        Err(error) if transaction.unit_root && error.kind() == io::ErrorKind::NotFound => {}
        _ => validate_real_directory(
            &transaction.materialization_root,
            "materialization transaction root",
        )?,
    }
    if transaction.published_target_directories.len()
        != transaction.published_target_identities.len()
    {
        return Err(context_error(
            "materialization transaction has no identity for every published directory",
        ));
    }
    let published = transaction
        .published_target_directories
        .iter()
        .cloned()
        .zip(transaction.published_target_identities.iter().cloned())
        .map(|(target_directory, identity)| {
            super::export::validate_repository_basename(&target_directory)?;
            Ok(OwnedMaterialization {
                target_directory,
                identity,
            })
        })
        .collect::<Result<Vec<_>, DaemonError>>()?;
    let pending = match (
        transaction.pending_target_directory,
        transaction.pending_target_identity,
    ) {
        (None, None) => None,
        (Some(target_directory), Some(identity)) => {
            super::export::validate_repository_basename(&target_directory)?;
            Some(OwnedMaterialization {
                target_directory,
                identity,
            })
        }
        _ => {
            return Err(context_error(
                "materialization transaction has an incomplete pending directory intent",
            ))
        }
    };
    for materialization in published.iter().chain(pending.iter()) {
        let destination = transaction
            .materialization_root
            .join(&materialization.target_directory);
        match fs::symlink_metadata(&destination) {
            Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
                return Err(context_error(
                    "materialization transaction destination is not a real directory",
                ));
            }
            Ok(_) => {
                if directory_identity(&destination)? != materialization.identity {
                    return Err(context_error(
                        "materialization transaction destination identity changed",
                    ));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(context_io_error(
                    "inspect materialization transaction destination",
                    error,
                ));
            }
        }
    }
    let mut rollback = published;
    if let Some(pending) = pending {
        rollback.push(pending);
    }
    rollback_materializations(&transaction.materialization_root, &rollback)?;
    if transaction.unit_root {
        remove_unit_root(&transaction.materialization_root)?;
    }
    if let (Some(control_destination), Some(control_identity)) = (
        transaction.control_destination.as_deref(),
        transaction.control_identity.as_ref(),
    ) {
        remove_owned_directory(
            control_destination,
            control_identity,
            "roll back managed context publication",
        )?;
        if let Some(parent) = control_destination.parent() {
            sync_directory(parent)?;
        }
    } else if let Some(control_destination) = transaction.control_destination.as_deref() {
        match fs::symlink_metadata(control_destination) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Ok(_) => {
                return Err(context_error(
                    "materialization transaction has no control-directory identity",
                ));
            }
            Err(error) => {
                return Err(context_io_error(
                    "inspect incomplete managed context publication",
                    error,
                ));
            }
        }
    }
    if let Some(ownership_file) = transaction.ownership_file.as_deref() {
        match fs::remove_file(ownership_file) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(context_io_error("remove materialization ownership", error)),
        }
    }
    if transaction.unit_root {
        return Ok(());
    }
    sync_directory(&transaction.materialization_root)
}

#[cfg(test)]
pub(super) fn test_recover_pending_materialization_after_rename(
    staging_root: &Path,
    source: &Path,
    destination: &Path,
) -> Result<(), DaemonError> {
    let identity = directory_identity(source)?;
    let target_directory = destination
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| context_error("test materialization destination is not UTF-8"))?;
    let transaction = MaterializationTransaction {
        materialization_root: destination
            .parent()
            .ok_or_else(|| context_error("test materialization destination has no parent"))?
            .to_path_buf(),
        target_directories: vec![target_directory.to_string()],
        published_target_directories: Vec::new(),
        published_target_identities: Vec::new(),
        pending_target_directory: Some(target_directory.to_string()),
        pending_target_identity: Some(identity),
        control_destination: None,
        control_identity: None,
        ownership_file: None,
        unit_root: false,
    };
    write_materialization_transaction_value(staging_root, &transaction)?;
    publish_directory_no_clobber(source, destination)?;
    cleanup_materialization_transaction(staging_root)
}

#[cfg(test)]
pub(super) fn test_roll_back_unit_root(
    staging_root: &Path,
    unit_root: &Path,
) -> Result<(), DaemonError> {
    let transaction = MaterializationTransaction {
        materialization_root: unit_root.to_path_buf(),
        target_directories: Vec::new(),
        published_target_directories: Vec::new(),
        published_target_identities: Vec::new(),
        pending_target_directory: None,
        pending_target_identity: None,
        control_destination: None,
        control_identity: None,
        ownership_file: None,
        unit_root: true,
    };
    write_materialization_transaction_value(staging_root, &transaction)?;
    cleanup_materialization_transaction(staging_root)
}

#[cfg(test)]
pub(super) fn test_reject_replaced_materialization(
    staging_root: &Path,
    source: &Path,
    destination: &Path,
    replacement: &Path,
) -> Result<(), DaemonError> {
    let identity = directory_identity(source)?;
    let target_directory = destination
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| context_error("test materialization destination is not UTF-8"))?;
    let transaction = MaterializationTransaction {
        materialization_root: destination
            .parent()
            .ok_or_else(|| context_error("test materialization destination has no parent"))?
            .to_path_buf(),
        target_directories: vec![target_directory.to_string()],
        published_target_directories: vec![target_directory.to_string()],
        published_target_identities: vec![identity],
        pending_target_directory: None,
        pending_target_identity: None,
        control_destination: None,
        control_identity: None,
        ownership_file: None,
        unit_root: false,
    };
    write_materialization_transaction_value(staging_root, &transaction)?;
    publish_directory_no_clobber(source, destination)?;
    fs::remove_dir_all(destination)
        .map_err(|error| context_io_error("replace test materialization", error))?;
    fs::rename(replacement, destination)
        .map_err(|error| context_io_error("install replacement test materialization", error))?;
    cleanup_materialization_transaction(staging_root)
}

fn ensure_path_absent(path: &Path, label: &str) -> Result<(), DaemonError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err(context_error(format!(
            "{label} `{}` already exists",
            path.display()
        ))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(context_io_error(
            "inspect path before managed context materialization",
            error,
        )),
    }
}

fn read_publication_receipt(
    path: &Path,
) -> Result<Option<DevelopmentContextPublicationReceipt>, DaemonError> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(context_io_error("open import publication receipt", error)),
    };
    let metadata = file
        .metadata()
        .map_err(|error| context_io_error("inspect import publication receipt", error))?;
    if !metadata.is_file() || metadata.len() > MAX_PUBLICATION_RECEIPT_BYTES as u64 {
        return Err(context_error(
            "development context publication receipt must be a bounded regular file",
        ));
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_PUBLICATION_RECEIPT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| context_io_error("read import publication receipt", error))?;
    if bytes.len() > MAX_PUBLICATION_RECEIPT_BYTES {
        return Err(context_error(
            "development context publication receipt exceeds its size limit",
        ));
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| context_error("development context publication receipt is invalid"))
}

fn validate_publication_receipt(
    receipt: &DevelopmentContextPublicationReceipt,
    request: &DevelopmentContextImportRequest,
    publication_id: &str,
    canonical_destination: &Path,
    require_original_head: bool,
    require_repository_directories: bool,
) -> Result<(), DaemonError> {
    let materialization_root = publication_materialization_root(receipt, canonical_destination)?;
    if ![
        PUBLICATION_RECEIPT_SCHEMA_VERSION,
        DIRECTORY_RECEIPT_SCHEMA_VERSION,
    ]
    .contains(&receipt.schema_version)
        || receipt.publication_id != publication_id
        || receipt.archive_sha256 != request.expected_archive_sha256.to_ascii_lowercase()
        || receipt.project_id != request.expected_project_id
        || receipt.destination_root != canonical_destination
        || receipt.repositories.is_empty()
        || receipt.source_repository_binding_sha256s.len() != receipt.repositories.len()
        || receipt
            .source_repository_binding_sha256s
            .iter()
            .any(|digest| {
                digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
    {
        return Err(context_error(
            "development context publication receipt does not match the import",
        ));
    }
    validate_optional_project_name(receipt.project_name.as_deref())?;
    if let Some(expected) = request.expected_source_repositories.as_deref() {
        let expected_binding_sha256s = expected
            .iter()
            .map(source_repository_binding_sha256)
            .collect::<Vec<_>>();
        if receipt.source_repository_binding_sha256s != expected_binding_sha256s {
            return Err(context_error(
                "development context publication source repositories do not match the import",
            ));
        }
    }
    let mut repository_ids = BTreeSet::new();
    let mut target_directories = BTreeSet::new();
    let mut primary_ids = Vec::new();
    for repository in &receipt.repositories {
        validate_publication_id(&repository.repository_id)?;
        super::export::validate_repository_basename(&repository.target_directory)?;
        if repository.workspace_kind.is_git() {
            validate_git_oid(&repository.head_sha)?;
        } else if ![DIRECTORY_RECEIPT_SCHEMA_VERSION].contains(&receipt.schema_version)
            || !repository.head_sha.is_empty()
        {
            return Err(context_error(
                "directory publication receipt contains invalid Git metadata",
            ));
        }
        if !repository_ids.insert(repository.repository_id.clone())
            || !target_directories.insert(repository.target_directory.to_lowercase())
            || repository.destination_path
                != materialization_root.join(&repository.target_directory)
        {
            return Err(context_error(
                "development context publication receipt has invalid repository mappings",
            ));
        }
        if require_repository_directories {
            let repository_metadata =
                fs::symlink_metadata(&repository.destination_path).map_err(|error| {
                    context_io_error("inspect published repository destination", error)
                })?;
            if repository_metadata.file_type().is_symlink() || !repository_metadata.is_dir() {
                return Err(context_error(
                    "published repository destination must be a real directory",
                ));
            }
            if require_original_head
                && repository.workspace_kind.is_git()
                && git_text_isolated(&repository.destination_path, &["rev-parse", "HEAD"])?
                    != repository.head_sha
            {
                return Err(context_error(
                    "published repository head does not match its receipt",
                ));
            }
        }
        if repository.role == DevelopmentRepositoryRole::Primary {
            primary_ids.push(repository.repository_id.as_str());
        }
    }
    if primary_ids.as_slice() != [receipt.primary_repository_id.as_str()] {
        return Err(context_error(
            "development context publication receipt has invalid primary repository mapping",
        ));
    }
    Ok(())
}

fn sync_directory(path: &Path) -> Result<(), DaemonError> {
    #[cfg(unix)]
    File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(|error| context_io_error("sync imported project directory", error))?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn publish_directory_no_clobber(source: &Path, destination: &Path) -> Result<(), DaemonError> {
    use std::os::unix::ffi::OsStrExt;
    let source = std::ffi::CString::new(source.as_os_str().as_bytes())
        .map_err(|_| context_error("import staging path contains NUL"))?;
    let destination = std::ffi::CString::new(destination.as_os_str().as_bytes())
        .map_err(|_| context_error("import destination path contains NUL"))?;
    let result =
        unsafe { libc::renamex_np(source.as_ptr(), destination.as_ptr(), libc::RENAME_EXCL) };
    if result == 0 {
        Ok(())
    } else {
        Err(context_io_error(
            "publish imported project",
            io::Error::last_os_error(),
        ))
    }
}

#[cfg(target_os = "linux")]
fn publish_directory_no_clobber(source: &Path, destination: &Path) -> Result<(), DaemonError> {
    use std::os::unix::ffi::OsStrExt;
    let source = std::ffi::CString::new(source.as_os_str().as_bytes())
        .map_err(|_| context_error("import staging path contains NUL"))?;
    let destination = std::ffi::CString::new(destination.as_os_str().as_bytes())
        .map_err(|_| context_error("import destination path contains NUL"))?;
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            source.as_ptr(),
            libc::AT_FDCWD,
            destination.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(context_io_error(
            "publish imported project",
            io::Error::last_os_error(),
        ))
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn publish_directory_no_clobber(source: &Path, destination: &Path) -> Result<(), DaemonError> {
    if destination.exists() {
        return Err(context_error(format!(
            "development context destination `{}` already exists",
            destination.display()
        )));
    }
    fs::rename(source, destination)
        .map_err(|error| context_io_error("publish imported project", error))
}

struct ImportCleanup {
    staging_root: PathBuf,
    ownership_path: Option<PathBuf>,
    committed: bool,
}

impl ImportCleanup {
    fn new(staging_root: PathBuf, ownership_path: Option<PathBuf>) -> Self {
        Self {
            staging_root,
            ownership_path,
            committed: false,
        }
    }

    fn commit(&mut self) {
        self.committed = true;
    }
}

impl Drop for ImportCleanup {
    fn drop(&mut self) {
        if !self.committed {
            if let Err(error) = cleanup_materialization_transaction(&self.staging_root) {
                tracing::error!(error = %error, "managed materialization rollback during import drop failed; recovery journal retained");
                return;
            }
            if let Some(path) = self.ownership_path.as_deref() {
                match fs::remove_file(path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => {
                        tracing::error!(error = %error, "managed materialization ownership cleanup during import drop failed");
                    }
                }
            }
        }
        match fs::remove_dir_all(&self.staging_root) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::error!(error = %error, "managed import staging cleanup during import drop failed");
            }
        }
    }
}

#[cfg(all(test, unix))]
#[test]
fn mp11_fifo_input_fails_without_waiting_for_a_writer() {
    crate::test_support::assert_fifo_rejected(|path| {
        read_materialization_ownership(&path).is_err()
    });
}

#[cfg(test)]
#[test]
fn mp11_failed_materialization_cleanup_keeps_recovery_journal_and_ownership() {
    let root = std::env::temp_dir().join(format!("mp11-recovery-{:016x}", rand::random::<u64>()));
    let staging = root.join("staging");
    fs::create_dir_all(&staging).unwrap();
    let journal = staging.join(MATERIALIZATION_TRANSACTION_FILE);
    let ownership = root.join("ownership.json");
    fs::write(&journal, b"invalid synthetic journal").unwrap();
    fs::write(&ownership, b"synthetic ownership").unwrap();
    drop(ImportCleanup::new(staging, Some(ownership.clone())));
    let preserved = journal.exists() && ownership.exists();
    fs::remove_dir_all(root).unwrap();
    assert!(preserved, "failed rollback destroyed its recovery proof");
}

#[cfg(all(test, unix))]
#[test]
fn mp11_fifo_archive_and_publication_receipt_inputs_fail_without_a_writer() {
    crate::test_support::assert_fifo_rejected(|path| {
        let snapshot = path.with_extension("snapshot");
        snapshot_and_hash_archive(&path, &snapshot).is_err()
    });
    crate::test_support::assert_fifo_rejected(|path| read_publication_receipt(&path).is_err());
}

#[cfg(all(test, unix))]
#[test]
fn mp11_identity_conflict_keeps_recovery_proof_across_restart() {
    let root = std::env::temp_dir().join(format!(
        "mp11-identity-recovery-{:016x}",
        rand::random::<u64>()
    ));
    let staging = root.join("staging");
    let materializations = root.join("workspace");
    let source = root.join("source");
    let destination = materializations.join("repo");
    let replacement = root.join("replacement");
    for directory in [&staging, &materializations, &source, &replacement] {
        fs::create_dir_all(directory).unwrap();
    }
    fs::write(replacement.join("user-file"), b"synthetic replacement").unwrap();
    assert!(
        test_reject_replaced_materialization(&staging, &source, &destination, &replacement)
            .is_err()
    );
    let ownership = root.join("ownership.json");
    fs::write(&ownership, b"synthetic ownership").unwrap();
    drop(ImportCleanup::new(staging.clone(), Some(ownership.clone())));
    assert!(staging.join(MATERIALIZATION_TRANSACTION_FILE).is_file() && ownership.is_file());
    assert!(cleanup_materialization_transaction(&staging).is_err());
    assert!(destination.join("user-file").is_file());
    assert!(staging.join(MATERIALIZATION_TRANSACTION_FILE).is_file() && ownership.is_file());
    fs::remove_dir_all(root).unwrap();
}
