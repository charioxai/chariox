use super::*;
use crate::account_profile::ProviderAccountProfileRegistry;
use crate::error::DaemonError;
use crate::managed_context::development::DevelopmentRepositoryRole;
use crate::managed_context::development::DevelopmentSourceRepositoryBinding;
use crate::managed_context::event_connections;
use crate::managed_context::event_connections::ManagedContextEventConnectionImportTarget;
use std::fs;
use std::path::Path;
use std::path::PathBuf;

mod vault_login;

use crate::managed_context::kernel::{
    KernelContextCompatibility, KernelContextPayload, KernelContextSnapshot,
};

#[test]
fn explicit_empty_package_applies_a_real_development_context_without_kernel_state() {
    let root = std::env::temp_dir().join(format!(
        "chariox-managed-context-empty-apply-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    let repository = root.join("repository");
    fs::create_dir_all(&repository).expect("create source repository");
    git(&repository, &["init", "-b", "main"]);
    git(
        &repository,
        &["config", "user.email", "tests@chariox.local"],
    );
    git(&repository, &["config", "user.name", "Chariox Tests"]);
    fs::write(repository.join("tracked.txt"), "explicit Empty\n").expect("write source file");
    git(&repository, &["add", "tracked.txt"]);
    git(&repository, &["commit", "-m", "initial"]);
    let development = crate::managed_context::development::export_development_context(
        crate::managed_context::development::DevelopmentContextExportRequest {
            project_id: "project-empty-apply".to_string(),
            repositories: vec![
                crate::managed_context::development::DevelopmentRepositorySelection {
                    workspace_id: "workspace-primary".to_string(),
                    worktree_id: None,
                    worktree_path: repository,
                    role: crate::managed_context::development::DevelopmentRepositoryRole::Primary,
                },
            ],
            archive_path: root.join("development.tar.gz"),
        },
    )
    .expect("export development context");
    let binding = ManagedContextPackageBinding {
        plan: ManagedContextPlanBinding {
            destination: None,
            context_id: "context-empty-apply".to_string(),
            plan_digest: format!("sha256:{}", "1".repeat(64)),
            kernel_context: ManagedContextKernelSelection::Empty,
            development: ManagedContextDevelopmentSelection::SourceProjects {
                projects: vec![
                    crate::managed_context::package::ManagedContextSourceProject {
                        project_id: "project-empty-apply".to_string(),
                        repositories: vec![DevelopmentSourceRepositoryBinding {
                            role: DevelopmentRepositoryRole::Primary,
                            workspace_id: "workspace-primary".to_string(),
                            worktree_id: None,
                        }],
                    },
                ],
            },
            provider_accounts: ManagedContextProviderAccountSelection::None,
            git_credentials: ManagedContextGitCredentialSelection::None,
            event_connections: Default::default(),
        },
        target_environment_id: "environment-empty-apply".to_string(),
        source_kernel_id: "source-kernel-empty-apply".to_string(),
        source_key_thumbprint: "a".repeat(64),
        target_kernel_id: "target-kernel-empty-apply".to_string(),
        target_key_thumbprint: "b".repeat(64),
    };
    let package = export_managed_context_package(ManagedContextPackageExportRequest {
        plan: binding.plan.clone(),
        target_environment_id: binding.target_environment_id.clone(),
        source_kernel_id: binding.source_kernel_id.clone(),
        source_key_thumbprint: binding.source_key_thumbprint.clone(),
        target_kernel_id: binding.target_kernel_id.clone(),
        target_key_thumbprint: binding.target_key_thumbprint.clone(),
        development: ManagedContextPackageDevelopment::FromSource {
            archives: vec![
                crate::managed_context::package::ManagedContextPackageDevelopmentArchive {
                    archive_path: development.archive_path,
                    archive_sha256: development.archive_sha256,
                },
            ],
        },
        kernel_context: ManagedContextPackageKernel::Empty,
        provider_accounts: ManagedContextPackageProviderAccounts::None,
        git_credentials: ManagedContextPackageGitCredentials::None,
        event_connections: Default::default(),
        package_path: root.join("context.chariox"),
    })
    .expect("compose explicit Empty package");
    let receipt = apply_managed_context_package(ManagedContextPackageApplicationRequest {
        transfer_id: "ctx_empty_apply".to_string(),
        package_path: package.package_path,
        expected_package_sha256: package.package_sha256,
        expected_binding: binding,
        development_destination_root: root.join("managed/project"),
        target_private_key: "unused-for-explicit-empty".to_string(),
        context_import_target: None,
        provider_account_target: None,
        git_credential_target: None,
        event_connection_target: None,
    })
    .expect("apply explicit Empty package");
    assert!(matches!(
        receipt.kernel_context,
        ManagedContextImportedKernelContext::Empty
    ));
    let ManagedContextImportedDevelopment::FromSource { projects } = receipt.development else {
        panic!("selected development context became Empty")
    };
    let receipt = &projects[0].receipt;
    assert_eq!(
        fs::read_to_string(receipt.repositories[0].destination_path.join("tracked.txt"))
            .expect("read imported file"),
        "explicit Empty\n"
    );
    fs::remove_dir_all(root).expect("remove Empty apply fixture");
}

/// Two Projects, each a real repository, exported as separate archives under one plan.
struct TwoProjectPackage {
    root: PathBuf,
    package: ManagedContextPackageExportResult,
    binding: ManagedContextPackageBinding,
}

fn export_two_projects(label: &str, second_archive_project_id: &str) -> TwoProjectPackage {
    export_two_projects_named(label, second_archive_project_id, None)
}

/// `repository_name` gives both Projects a repository of that name, as two Projects of one machine often have.
fn export_two_projects_named(
    label: &str,
    second_archive_project_id: &str,
    repository_name: Option<&str>,
) -> TwoProjectPackage {
    use crate::managed_context::development::{
        export_development_context, DevelopmentContextExportRequest, DevelopmentRepositorySelection,
    };
    let root = std::env::temp_dir().join(format!(
        "chariox-managed-context-{label}-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    let mut archives = Vec::new();
    let mut projects = Vec::new();
    for (name, archive_project_id) in [
        ("alpha", "project-alpha"),
        ("beta", second_archive_project_id),
    ] {
        let repository = match repository_name {
            Some(repository_name) => root.join(format!("source-{name}")).join(repository_name),
            None => root.join(format!("source-{name}")),
        };
        fs::create_dir_all(&repository).expect("create source repository");
        git(&repository, &["init", "-b", "main"]);
        git(
            &repository,
            &["config", "user.email", "tests@chariox.local"],
        );
        git(&repository, &["config", "user.name", "Chariox Tests"]);
        fs::write(repository.join("tracked.txt"), format!("{name}\n")).expect("write source file");
        git(&repository, &["add", "tracked.txt"]);
        git(&repository, &["commit", "-m", "initial"]);
        let exported = export_development_context(DevelopmentContextExportRequest {
            project_id: archive_project_id.to_string(),
            repositories: vec![DevelopmentRepositorySelection {
                workspace_id: format!("workspace-{name}"),
                worktree_id: None,
                worktree_path: repository,
                role: DevelopmentRepositoryRole::Primary,
            }],
            archive_path: root.join(format!("{name}.tar.gz")),
        })
        .expect("export development context");
        archives.push(ManagedContextPackageDevelopmentArchive {
            archive_path: exported.archive_path,
            archive_sha256: exported.archive_sha256,
        });
        projects.push(ManagedContextSourceProject {
            project_id: format!("project-{name}"),
            repositories: vec![DevelopmentSourceRepositoryBinding {
                role: DevelopmentRepositoryRole::Primary,
                workspace_id: format!("workspace-{name}"),
                worktree_id: None,
            }],
        });
    }
    let binding = ManagedContextPackageBinding {
        plan: ManagedContextPlanBinding {
            destination: None,
            context_id: "context-two-projects".to_string(),
            plan_digest: format!("sha256:{}", "1".repeat(64)),
            kernel_context: ManagedContextKernelSelection::Empty,
            development: ManagedContextDevelopmentSelection::SourceProjects { projects },
            provider_accounts: ManagedContextProviderAccountSelection::None,
            git_credentials: ManagedContextGitCredentialSelection::None,
            event_connections: Default::default(),
        },
        target_environment_id: "environment-two-projects".to_string(),
        source_kernel_id: "source-kernel".to_string(),
        source_key_thumbprint: "a".repeat(64),
        target_kernel_id: "target-kernel".to_string(),
        target_key_thumbprint: "b".repeat(64),
    };
    let package = export_managed_context_package(ManagedContextPackageExportRequest {
        plan: binding.plan.clone(),
        target_environment_id: binding.target_environment_id.clone(),
        source_kernel_id: binding.source_kernel_id.clone(),
        source_key_thumbprint: binding.source_key_thumbprint.clone(),
        target_kernel_id: binding.target_kernel_id.clone(),
        target_key_thumbprint: binding.target_key_thumbprint.clone(),
        development: ManagedContextPackageDevelopment::FromSource { archives },
        kernel_context: ManagedContextPackageKernel::Empty,
        provider_accounts: ManagedContextPackageProviderAccounts::None,
        git_credentials: ManagedContextPackageGitCredentials::None,
        event_connections: Default::default(),
        package_path: root.join("context.chariox"),
    })
    .expect("export a package of two Projects");
    assert_eq!(package.development_archive_sha256s.len(), 2);
    TwoProjectPackage {
        root,
        package,
        binding,
    }
}

fn apply_two_projects(
    fixture: &TwoProjectPackage,
) -> Result<ManagedContextPackageImportReceipt, DaemonError> {
    apply_two_projects_at(fixture, fixture.root.join("managed/project"))
}

fn apply_two_projects_at(
    fixture: &TwoProjectPackage,
    development_destination_root: PathBuf,
) -> Result<ManagedContextPackageImportReceipt, DaemonError> {
    apply_managed_context_package(ManagedContextPackageApplicationRequest {
        transfer_id: "ctx_two_projects".to_string(),
        package_path: fixture.package.package_path.clone(),
        expected_package_sha256: fixture.package.package_sha256.clone(),
        expected_binding: fixture.binding.clone(),
        development_destination_root,
        target_private_key: "unused-for-explicit-empty".to_string(),
        context_import_target: None,
        provider_account_target: None,
        git_credential_target: None,
        event_connection_target: None,
    })
}

#[test]
fn a_package_of_two_projects_lands_each_in_its_own_sibling_root() {
    let fixture = export_two_projects("two-projects-apply", "project-beta");
    let receipt = apply_two_projects(&fixture).expect("apply two Projects");
    let ManagedContextImportedDevelopment::FromSource { projects } = receipt.development else {
        panic!("selected development context became Empty")
    };
    assert_eq!(
        projects
            .iter()
            .map(|project| project.project_id.as_str())
            .collect::<Vec<_>>(),
        ["project-alpha", "project-beta"]
    );
    let parent = fixture.root.join("managed");
    assert_eq!(projects[0].receipt.destination_root, parent.join("project"));
    assert_eq!(
        projects[1].receipt.destination_root,
        parent.join("project-1")
    );
    for (project, name) in projects.iter().zip(["alpha", "beta"]) {
        assert_eq!(
            fs::read_to_string(
                project.receipt.repositories[0]
                    .destination_path
                    .join("tracked.txt")
            )
            .expect("read imported file"),
            format!("{name}\n")
        );
    }
    fs::remove_dir_all(fixture.root).expect("remove two-Project fixture");
}

/// A managed kernel keeps every repository under its repository root, so each Project of one copy needs its own
/// directory there: two repositories named `app` must not meet at `<repository root>/app`.
#[test]
fn two_projects_with_the_same_repository_name_land_apart_on_a_managed_kernel() {
    crate::test_support::isolated_env_test!();
    let _lock = crate::env_lock::lock();
    let fixture = export_two_projects_named("two-projects-same-name", "project-beta", Some("app"));
    let control_state = fixture.root.join("control-state");
    let control_parent = control_state.join("managed-context-workspaces");
    let repository_root = fixture.root.join("repositories");
    fs::create_dir_all(&control_parent).expect("create the control parent");
    fs::create_dir_all(&repository_root).expect("create the managed repository root");
    let _environment = ManagedRepositoryEnvironment::set(&control_state, &repository_root);

    let receipt = apply_two_projects_at(&fixture, control_parent.join("project"))
        .expect("two Projects with the same repository name copy to a managed kernel");
    let ManagedContextImportedDevelopment::FromSource { projects } = receipt.development else {
        panic!("selected development context became Empty")
    };
    let placed: Vec<_> = projects
        .iter()
        .map(|project| project.receipt.repositories[0].destination_path.clone())
        .collect();
    assert_eq!(
        placed,
        [
            repository_root.join("app"),
            repository_root.join("project-1").join("app")
        ]
    );
    for (path, name) in placed.iter().zip(["alpha", "beta"]) {
        assert_eq!(
            fs::read_to_string(path.join("tracked.txt")).expect("read imported file"),
            format!("{name}\n"),
            "{} holds the Project it was copied from",
            path.display()
        );
    }

    crate::managed_context::development::cleanup_development_context_publications(
        &control_parent.join("project"),
        "ctx_two_projects",
        2,
    )
    .expect("remove both Projects");
    assert_eq!(
        fs::read_dir(&repository_root).unwrap().count(),
        0,
        "no repository and no Project directory stays behind"
    );
    fs::remove_dir_all(fixture.root).expect("remove two-Project fixture");
}

#[cfg(unix)]
#[test]
fn a_second_cleanup_pass_removes_the_project_the_first_could_not() {
    let fixture = export_two_projects("two-projects-second-pass", "project-beta");
    apply_two_projects(&fixture).expect("apply two Projects");
    let parent = fixture.root.join("managed");
    let first = parent.join("project");
    let second = parent.join("project-1");
    // The later Project cannot be removed while something other than its directory stands in its place.
    let moved = parent.join("project-1.moved");
    fs::rename(&second, &moved).expect("move the second Project aside");
    std::os::unix::fs::symlink(&moved, &second).expect("stand a link in its place");

    let error =
        crate::managed_context::development::cleanup_present_development_context_publications(
            &first,
            "ctx_two_projects",
        )
        .expect_err("the second Project cannot be removed behind a link");
    assert!(
        error.to_string().contains("could not be removed"),
        "{error}"
    );
    assert!(!first.exists(), "the first Project is removed all the same");

    fs::remove_file(&second).expect("take the link away");
    fs::rename(&moved, &second).expect("put the second Project back");
    crate::managed_context::development::cleanup_present_development_context_publications(
        &first,
        "ctx_two_projects",
    )
    .expect("the next pass removes what the first left");
    assert!(
        !second.exists(),
        "the second Project must not stay behind once the first is gone"
    );
    fs::remove_dir_all(fixture.root).expect("remove two-Project fixture");
}

#[test]
fn a_second_project_that_fails_to_import_takes_the_first_back_out() {
    // The second archive carries another Project than the plan names, so it is refused after the first landed.
    let fixture = export_two_projects("two-projects-rollback", "project-other");
    let error = apply_two_projects(&fixture).expect_err("a mismatched second Project fails");
    assert!(
        !error.to_string().contains("roll back"),
        "the rollback itself must succeed: {error}"
    );
    let parent = fixture.root.join("managed");
    assert!(
        !parent.join("project").exists(),
        "the first Project must not stay behind"
    );
    assert!(!parent.join("project-1").exists());
    fs::remove_dir_all(fixture.root).expect("remove two-Project fixture");
}

#[test]
fn package_extraction_reclaims_interrupted_staging_before_measuring_room() {
    use crate::managed_context::limits::{tree_size, with_volume, DISK_RESERVE_BYTES};
    let fixture = PackageFixture::new("interrupted-staging");
    let exported =
        export_managed_context_package(fixture.export_request(ManagedContextPackageKernel::Empty))
            .expect("export package");
    let package_directory = exported
        .package_path
        .parent()
        .expect("package parent")
        .to_path_buf();
    let package_size = fs::metadata(&exported.package_path)
        .expect("package size")
        .len();
    // A crash left a fully extracted staging directory behind.
    let stale = component_root_for_package(&exported.package_path).expect("component root");
    fs::create_dir(&stale).expect("create stale staging");
    fs::write(stale.join("development.tar.gz"), vec![0_u8; 64 * 1024]).expect("stale component");
    // Room for the package's extraction once the stale staging is gone, not while it still counts.
    let capacity =
        DISK_RESERVE_BYTES + tree_size(&package_directory) - 64 * 1024 + package_size + 4096;
    let extracted = with_volume(&package_directory, capacity, || {
        extract_managed_context_package(fixture.import_request(&exported))
    })
    .expect("the retry fits once the interrupted staging is reclaimed");
    drop(extracted);
    fixture.cleanup();
}

#[test]
fn empty_package_round_trips_as_explicit_empty_context() {
    let fixture = PackageFixture::new("empty");
    let exported =
        export_managed_context_package(fixture.export_request(ManagedContextPackageKernel::Empty))
            .expect("export explicit Empty package");
    assert!(exported.kernel_context_snapshot_sha256.is_none());
    let extracted = extract_managed_context_package(fixture.import_request(&exported))
        .expect("extract explicit Empty package");
    assert!(matches!(
        extracted.kernel_context,
        ManagedContextPackageKernel::Empty
    ));
    let ExtractedManagedContextDevelopment::FromSource { archives } = &extracted.development else {
        panic!("selected development context became Empty")
    };
    let archive_path = &archives[0].archive_path;
    assert_eq!(
        fs::read(archive_path).expect("read development component"),
        fixture.development_bytes
    );
    let component_root = extracted.component_root().to_path_buf();
    drop(extracted);
    assert!(!component_root.exists());
    fixture.cleanup();
}

#[test]
fn package_readers_recover_retained_older_schema_packages() {
    {
        // Provider account package reader recovers a retained schema two package.
        let fixture = PackageFixture::new("schema-two");
        let exported = export_managed_context_package(
            fixture.export_request(ManagedContextPackageKernel::Empty),
        )
        .expect("export current package");
        let legacy_export = rewrite_package_schema(exported, 2, true, true);
        let extracted = extract_managed_context_package(fixture.import_request(&legacy_export))
            .expect("extract retained schema-two package");
        assert!(matches!(
            extracted.provider_accounts,
            ManagedContextPackageProviderAccounts::None
        ));
        assert!(matches!(
            extracted.git_credentials,
            ManagedContextPackageGitCredentials::None
        ));
        drop(extracted);
        fixture.cleanup();
    }
    {
        // Git credential package reader recovers a retained schema three package.
        let fixture = PackageFixture::new("schema-three");
        let exported = export_managed_context_package(
            fixture.export_request(ManagedContextPackageKernel::Empty),
        )
        .expect("export current package");
        let legacy_export = rewrite_package_schema(exported, 3, false, true);
        let extracted = extract_managed_context_package(fixture.import_request(&legacy_export))
            .expect("extract retained schema-three package");
        assert!(matches!(
            extracted.git_credentials,
            ManagedContextPackageGitCredentials::None
        ));
        drop(extracted);
        fixture.cleanup();
    }
}

fn rewrite_package_schema(
    exported: ManagedContextPackageExportResult,
    schema_version: u32,
    remove_provider_accounts: bool,
    remove_git_credentials: bool,
) -> ManagedContextPackageExportResult {
    let current = fs::read(&exported.package_path).expect("read current package");
    let manifest_start = PACKAGE_MAGIC.len() + 4;
    let manifest_length = u32::from_be_bytes(
        current[PACKAGE_MAGIC.len()..manifest_start]
            .try_into()
            .expect("manifest length"),
    ) as usize;
    let manifest_end = manifest_start + manifest_length;
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&current[manifest_start..manifest_end]).expect("parse manifest");
    manifest["schemaVersion"] = serde_json::json!(schema_version);
    let manifest_object = manifest.as_object_mut().expect("manifest object");
    if remove_provider_accounts {
        manifest_object.remove("providerAccounts");
    }
    if remove_git_credentials {
        manifest_object.remove("gitCredentials");
    }
    let plan_object = manifest_object
        .get_mut("plan")
        .and_then(serde_json::Value::as_object_mut)
        .expect("plan object");
    if remove_provider_accounts {
        plan_object.remove("providerAccounts");
    }
    if remove_git_credentials {
        plan_object.remove("gitCredentials");
    }
    let legacy_manifest = serde_json::to_vec(&manifest).expect("serialize legacy manifest");
    let mut legacy = Vec::with_capacity(current.len());
    legacy.extend_from_slice(PACKAGE_MAGIC);
    legacy.extend_from_slice(&(legacy_manifest.len() as u32).to_be_bytes());
    legacy.extend_from_slice(&legacy_manifest);
    legacy.extend_from_slice(&current[manifest_end..]);
    fs::write(&exported.package_path, &legacy).expect("write retained legacy package");
    ManagedContextPackageExportResult {
        package_sha256: sha256_bytes(&legacy),
        package_size_bytes: legacy.len() as u64,
        ..exported
    }
}

#[test]
fn package_applies_without_a_development_component_when_the_plan_selects_empty() {
    let fixture = PackageFixture::new("no-development");
    let mut request = fixture.export_request(ManagedContextPackageKernel::Empty);
    request.plan.development = ManagedContextDevelopmentSelection::Empty;
    request.development = ManagedContextPackageDevelopment::Empty;
    let exported = export_managed_context_package(request).expect("export no-development package");
    assert!(exported.development_archive_sha256s.is_empty());
    let binding = ManagedContextPackageBinding {
        plan: exported.plan.clone(),
        ..fixture.binding.clone()
    };
    let receipt = apply_managed_context_package(ManagedContextPackageApplicationRequest {
        transfer_id: "ctx_no_development".to_string(),
        package_path: exported.package_path,
        expected_package_sha256: exported.package_sha256,
        expected_binding: binding,
        development_destination_root: fixture.root.join("unused-development"),
        target_private_key: "unused-for-empty-context".to_string(),
        context_import_target: None,
        provider_account_target: None,
        git_credential_target: None,
        event_connection_target: None,
    })
    .expect("apply no-development package");
    assert!(matches!(
        receipt.development,
        ManagedContextImportedDevelopment::Empty
    ));
    assert!(!fixture.root.join("unused-development").exists());
    fixture.cleanup();
}

#[test]
fn package_manifest_carries_a_near_cloud_limit_plan() {
    let fixture = PackageFixture::new("large-plan");
    let mut request = fixture.export_request(ManagedContextPackageKernel::Empty);
    request.plan.development = ManagedContextDevelopmentSelection::SourceProjects {
        projects: vec![ManagedContextSourceProject {
            project_id: "project-large-plan".to_string(),
            repositories: (0..16)
                .map(|index| DevelopmentSourceRepositoryBinding {
                    role: if index == 0 {
                        DevelopmentRepositoryRole::Primary
                    } else {
                        DevelopmentRepositoryRole::Supporting
                    },
                    workspace_id: format!("workspace-{index}-{}", "x".repeat(4_060)),
                    worktree_id: None,
                })
                .collect(),
        }],
    };
    let plan_bytes = serde_json::to_vec(&request.plan).expect("serialize large plan");
    assert!(plan_bytes.len() > 63 * 1024);
    assert!(plan_bytes.len() <= MAX_PLAN_BINDING_BYTES);

    let exported = export_managed_context_package(request).expect("export near-limit plan");
    let package_bytes = fs::read(&exported.package_path).expect("read near-limit package");
    let manifest_length = u32::from_be_bytes(
        package_bytes[PACKAGE_MAGIC.len()..PACKAGE_MAGIC.len() + 4]
            .try_into()
            .expect("manifest length field"),
    ) as usize;
    assert!(manifest_length > 64 * 1024);
    assert!(manifest_length <= MAX_MANIFEST_BYTES);
    let extracted = extract_managed_context_package(fixture.import_request(&exported))
        .expect("extract near-limit plan");
    assert!(matches!(
        extracted.kernel_context,
        ManagedContextPackageKernel::Empty
    ));
    drop(extracted);
    fixture.cleanup();
}

#[test]
fn provider_account_package_round_trips_replays_without_overwrite_and_rolls_back() {
    let _lock = crate::env_lock::lock();
    let fixture = PackageFixture::new("provider-account");
    let _provider_homes = FixtureProviderHomes::new(&fixture.root.join("target-home"));
    let source_registry =
        ProviderAccountProfileRegistry::open(fixture.root.join("source/registry.json"))
            .expect("open source account registry");
    let source_profile = source_registry
        .create_managed("owner-a", "codex", "Source default")
        .expect("create source account");
    source_registry
        .set_default("owner-a", "codex", &source_profile.profile_id)
        .expect("select source default");
    let source_environment = source_registry
        .resolve_environment("owner-a", "codex", "default")
        .expect("resolve source account");
    fs::write(
        Path::new(&source_environment["CODEX_HOME"]).join("auth.json"),
        br#"{"token":"provider-package-secret"}"#,
    )
    .expect("write source provider credential");
    let materialization = source_registry
        .export_managed_context_materialization("owner-a", "codex", "default")
        .expect("export source provider account");
    assert!(!format!("{materialization:?}").contains("provider-package-secret"));

    let mut export = fixture.export_request(ManagedContextPackageKernel::Empty);
    export.plan.development = ManagedContextDevelopmentSelection::Empty;
    export.development = ManagedContextPackageDevelopment::Empty;
    export.plan.provider_accounts = ManagedContextProviderAccountSelection::Selected {
        accounts: vec![ManagedContextProviderAccount {
            provider: "codex".to_string(),
            account_profile: "default".to_string(),
        }],
    };
    export.provider_accounts = ManagedContextPackageProviderAccounts::Selected {
        materializations: vec![materialization],
        vault_logins: Vec::new(),
        vault_seed: None,
    };
    assert!(!format!("{export:?}").contains("provider-package-secret"));
    let exported = export_managed_context_package(export).expect("export provider account package");
    assert!(exported.provider_accounts_sha256.is_some());

    let target_registry =
        ProviderAccountProfileRegistry::open(fixture.root.join("target/registry.json"))
            .expect("open target account registry");
    let target_home = fixture.root.join("target-home");
    target_registry
        .migrate_effective_defaults("owner-a", &target_home)
        .expect("create target defaults");
    let target_default_profile = target_registry
        .get("owner-a", "codex", "default")
        .expect("resolve target default before import");
    let provider_target = ManagedContextProviderAccountImportTarget {
        registry: target_registry.clone(),
        owner_user_id: "owner-a".to_string(),
        config: crate::config::DaemonConfig::for_tests(),
    };
    let request = || ManagedContextPackageApplicationRequest {
        transfer_id: "ctx_provider_account".to_string(),
        package_path: exported.package_path.clone(),
        expected_package_sha256: exported.package_sha256.clone(),
        expected_binding: ManagedContextPackageBinding {
            plan: exported.plan.clone(),
            ..fixture.binding.clone()
        },
        development_destination_root: fixture.root.join("unused-development"),
        target_private_key: "unused-for-empty-context".to_string(),
        context_import_target: None,
        provider_account_target: Some(provider_target.clone()),
        git_credential_target: None,
        event_connection_target: None,
    };
    assert!(!format!("{:?}", request()).contains("provider-package-secret"));
    let receipt = apply_managed_context_package(request()).expect("apply provider account package");
    let ManagedContextImportedProviderAccounts::Selected { accounts, .. } =
        &receipt.provider_accounts
    else {
        panic!("selected provider account became None")
    };
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].profile_id, target_default_profile.profile_id);
    assert_eq!(
        target_registry
            .list("owner-a", Some("codex"))
            .expect("list imported target accounts")
            .len(),
        1,
        "a selected default must replace the empty target default instead of creating a dead duplicate",
    );
    let imported_environment = target_registry
        .resolve_environment("owner-a", "codex", "default")
        .expect("resolve imported target account");
    let imported_auth = Path::new(&imported_environment["CODEX_HOME"]).join("auth.json");
    assert_eq!(
        fs::read_to_string(&imported_auth).expect("read imported provider credential"),
        r#"{"token":"provider-package-secret"}"#
    );

    fs::write(&imported_auth, br#"{"token":"rotated-on-target"}"#)
        .expect("rotate target credential");
    let replay = apply_managed_context_package(request()).expect("replay provider account package");
    assert_eq!(replay.provider_accounts, receipt.provider_accounts);
    assert_eq!(
        fs::read_to_string(&imported_auth).expect("read rotated target credential"),
        r#"{"token":"rotated-on-target"}"#
    );

    rollback_managed_context_package_application(
        &receipt,
        "unused-for-empty-context",
        Some(&provider_target),
        None,
        None,
    )
    .expect("roll back provider account package");
    let restored_environment = target_registry
        .resolve_environment("owner-a", "codex", "default")
        .expect("resolve restored target default");
    assert_eq!(
        Path::new(&restored_environment["CODEX_HOME"]),
        target_home.join(".codex")
    );
    assert!(!imported_auth.exists());
    rollback_managed_context_package_application(
        &receipt,
        "unused-for-empty-context",
        Some(&provider_target),
        None,
        None,
    )
    .expect("repeat provider-account rollback");
    fixture.cleanup();
}

#[test]
fn provider_account_package_rejects_payload_not_selected_by_the_plan() {
    let fixture = PackageFixture::new("provider-account-binding");
    let source_registry =
        ProviderAccountProfileRegistry::open(fixture.root.join("source/registry.json"))
            .expect("open source account registry");
    let source_profile = source_registry
        .create_managed("owner-a", "codex", "Work")
        .expect("create source account");
    let source_environment = source_registry
        .resolve_environment("owner-a", "codex", &source_profile.profile_id)
        .expect("resolve source account");
    fs::write(
        Path::new(&source_environment["CODEX_HOME"]).join("auth.json"),
        br#"{"token":"must-not-package"}"#,
    )
    .expect("write source provider credential");
    let materialization = source_registry
        .export_managed_context_materialization("owner-a", "codex", &source_profile.profile_id)
        .expect("export source provider account");
    let mut export = fixture.export_request(ManagedContextPackageKernel::Empty);
    export.provider_accounts = ManagedContextPackageProviderAccounts::Selected {
        materializations: vec![materialization],
        vault_logins: Vec::new(),
        vault_seed: None,
    };
    let package_path = export.package_path.clone();
    let error = export_managed_context_package(export)
        .expect_err("unselected provider payload must be rejected");
    assert!(matches!(
        error,
        DaemonError::ManagedContext {
            code: "invalid_managed_context",
            retryable: false,
            ..
        }
    ));
    assert!(!package_path.exists());
    fixture.cleanup();
}

#[cfg(unix)]
#[test]
fn github_credential_package_replays_and_rolls_back_through_official_cli() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = PackageFixture::new("github-credential");
    let bin = fixture.root.join("fake-bin");
    let source_home = fixture.root.join("source-git-home");
    let target_home = fixture.root.join("target-git-home");
    fs::create_dir_all(&bin).expect("create fake command directory");
    fs::create_dir_all(&source_home).expect("create source Git home");
    fs::create_dir_all(&target_home).expect("create target Git home");
    fs::write(source_home.join("token"), "github-package-secret\n")
        .expect("write source GitHub token");
    let gh = bin.join("gh");
    fs::write(
        &gh,
        r#"#!/bin/sh
set -eu
case "$1 $2" in
  "auth token") test -f "$HOME/token" && /bin/cat "$HOME/token" ;;
  "auth login")
    /bin/cat > "$HOME/token"
    /bin/mkdir -p "$GH_CONFIG_DIR"
    /usr/bin/printf 'github.com:\n  user: test\n' > "$GH_CONFIG_DIR/hosts.yml"
    ;;
  "auth setup-git") /usr/bin/touch "$HOME/git-helper" ;;
  "auth logout")
    /bin/rm -f "$HOME/token" "$GH_CONFIG_DIR/hosts.yml"
    ;;
  *) exit 2 ;;
esac
"#,
    )
    .expect("write fake gh");
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o700)).expect("make fake gh executable");
    let git = bin.join("git");
    fs::write(
        &git,
        r#"#!/bin/sh
set -eu
case "$1 $2 $3" in
  "config --global --null")
    test -f "$HOME/git-helper" || exit 1
    printf '!gh auth git-credential\0'
    ;;
  "config --global --unset-all") /bin/rm -f "$HOME/git-helper" ;;
  "config --global --add") /usr/bin/touch "$HOME/git-helper" ;;
  "config --global --get-regexp") test -f "$HOME/git-helper" ;;
  "config --global --remove-section") /bin/rm -f "$HOME/git-helper" ;;
  *) exit 2 ;;
esac
"#,
    )
    .expect("write fake git");
    fs::set_permissions(&git, fs::Permissions::from_mode(0o700)).expect("make fake git executable");
    let path = bin.into_os_string();
    let source_context = crate::managed_context::scm::GitCredentialCommandContext::for_tests(
        source_home,
        path.clone(),
    );
    let target_context = crate::managed_context::scm::GitCredentialCommandContext::for_tests(
        target_home.clone(),
        path,
    );
    let selection = ManagedContextGitCredentialSelection::Selected {
        credential_ids: vec![crate::managed_context::scm::GITHUB_CREDENTIAL_ID.to_string()],
    };
    let materializations =
        crate::managed_context::scm::export_selected_git_credentials(&selection, &source_context)
            .expect("export selected GitHub credential");
    let mut export = fixture.export_request(ManagedContextPackageKernel::Empty);
    export.plan.development = ManagedContextDevelopmentSelection::Empty;
    export.development = ManagedContextPackageDevelopment::Empty;
    export.plan.git_credentials = selection;
    export.git_credentials = ManagedContextPackageGitCredentials::Selected { materializations };
    assert!(!format!("{export:?}").contains("github-package-secret"));
    let exported = export_managed_context_package(export).expect("export Git credential package");
    assert!(exported.git_credentials_sha256.is_some());
    let target = ManagedContextGitCredentialImportTarget {
        command_context: target_context,
    };
    let request = || ManagedContextPackageApplicationRequest {
        transfer_id: "ctx_github_credential".to_string(),
        package_path: exported.package_path.clone(),
        expected_package_sha256: exported.package_sha256.clone(),
        expected_binding: ManagedContextPackageBinding {
            plan: exported.plan.clone(),
            ..fixture.binding.clone()
        },
        development_destination_root: fixture.root.join("unused-development"),
        target_private_key: "unused-for-empty-context".to_string(),
        context_import_target: None,
        provider_account_target: None,
        git_credential_target: Some(target.clone()),
        event_connection_target: None,
    };
    let receipt = apply_managed_context_package(request()).expect("apply Git credential package");
    let ManagedContextImportedGitCredentials::Selected { credentials } = &receipt.git_credentials
    else {
        panic!("selected Git credential became None")
    };
    assert_eq!(credentials.len(), 1);
    assert_eq!(
        fs::read_to_string(target_home.join("token")).expect("read imported GitHub token"),
        "github-package-secret\n"
    );
    assert_eq!(
        apply_managed_context_package(request())
            .expect("replay Git credential package")
            .git_credentials,
        receipt.git_credentials
    );
    rollback_managed_context_package_application(
        &receipt,
        "unused-for-empty-context",
        None,
        Some(&target),
        None,
    )
    .expect("roll back Git credential package");
    assert!(!target_home.join("token").exists());
    fixture.cleanup();
}

#[test]
fn provider_account_rollback_attempts_every_import_after_one_failure() {
    let fixture = PackageFixture::new("provider-account-rollback-all");
    let source = ProviderAccountProfileRegistry::open(fixture.root.join("source/registry.json"))
        .expect("open source account registry");
    let mut materializations = Vec::new();
    for (provider, environment_key, relative_path) in [
        ("codex", "CODEX_HOME", "auth.json"),
        ("opencode", "XDG_DATA_HOME", "opencode/credentials.json"),
    ] {
        let profile = source
            .create_managed("owner-a", provider, provider)
            .expect("create source provider account");
        let environment = source
            .resolve_environment("owner-a", provider, &profile.profile_id)
            .expect("resolve source provider account");
        let credential = Path::new(&environment[environment_key]).join(relative_path);
        fs::create_dir_all(credential.parent().expect("credential parent"))
            .expect("create credential parent");
        fs::write(&credential, br#"{"token":"secret"}"#).expect("write provider credential");
        materializations.push(
            source
                .export_managed_context_materialization("owner-a", provider, &profile.profile_id)
                .expect("export provider credential"),
        );
    }

    let target = ProviderAccountProfileRegistry::open(fixture.root.join("target/registry.json"))
        .expect("open target account registry");
    let receipts = materializations
        .iter()
        .map(|materialization| {
            target
                .materialize_managed_context_replica(
                    "owner-a",
                    "context-rollback-all",
                    &"a".repeat(64),
                    materialization,
                )
                .expect("materialize target provider account")
        })
        .collect::<Vec<_>>();
    let mut conflicting_receipt = receipts[1].clone();
    conflicting_receipt.materialization_sha256 = "b".repeat(64);
    let imported = ManagedContextImportedProviderAccounts::Selected {
        accounts: vec![receipts[0].clone(), conflicting_receipt],
    };
    let target_binding = ManagedContextProviderAccountImportTarget {
        registry: target.clone(),
        owner_user_id: "owner-a".to_string(),
        config: crate::config::DaemonConfig::for_tests(),
    };
    rollback_imported_provider_accounts(Some(&target_binding), &imported, None)
        .expect_err("one conflicting receipt must report rollback failure");
    assert!(target
        .get("owner-a", "codex", &receipts[0].profile_id)
        .is_err());
    assert!(target
        .get("owner-a", "opencode", &receipts[1].profile_id)
        .is_ok());
    target
        .rollback_managed_context_replica("owner-a", &receipts[1])
        .expect("clean remaining provider account");
    fixture.cleanup();
}

#[test]
fn source_kernel_package_round_trips_with_identity_bindings() {
    let fixture = PackageFixture::new("source");
    let snapshot = fixture.kernel_snapshot();
    let exported = export_managed_context_package(fixture.export_request(
        ManagedContextPackageKernel::FromKernel(Box::new(snapshot.clone())),
    ))
    .expect("export source-kernel package");
    assert_eq!(
        exported.kernel_context_snapshot_sha256.as_deref(),
        Some(snapshot.snapshot_sha256.as_str())
    );
    let extracted = extract_managed_context_package(fixture.import_request(&exported))
        .expect("extract source-kernel package");
    match &extracted.kernel_context {
        ManagedContextPackageKernel::FromKernel(imported) => {
            assert_eq!(imported.as_ref(), &snapshot)
        }
        ManagedContextPackageKernel::Empty => panic!("source context silently became Empty"),
    }
    drop(extracted);
    fixture.cleanup();
}

#[test]
fn receipt_capacity_is_rejected_before_context_publication() {
    crate::test_support::isolated_env_test!();
    let _env_guard = crate::env_lock::lock();
    const CHILD: &str = "CHARIOX_TEST_RECEIPT_CAPACITY_CHILD";
    if std::env::var_os(CHILD).is_none() {
        // The oversized environment value intentionally exceeds exec limits.
        // Confine that fault to the child so unrelated Git/provider fixtures can run.
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "managed_context::package::tests::receipt_capacity_is_rejected_before_context_publication",
                "--exact", "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .expect("MP-08/MP-10 receipt capacity child should start");
        assert!(
            output.status.success()
                && String::from_utf8_lossy(&output.stdout)
                    .contains("test result: ok. 1 passed; 0 failed"),
            "MP-08/MP-10 receipt capacity child failed: stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let fixture = PackageFixture::new("receipt-capacity");
    let exported = export_managed_context_package(fixture.export_request(
        ManagedContextPackageKernel::FromKernel(Box::new(fixture.kernel_snapshot())),
    ))
    .expect("export receipt-capacity package");
    let binding = ManagedContextPackageBinding {
        plan: exported.plan.clone(),
        ..fixture.binding.clone()
    };
    let prior_capability_root = std::env::var_os("CHARIOX_CAPABILITY_ISOLATION_ROOT");
    let prior_vault_path = std::env::var_os("CHARIOX_MANAGED_VAULT_PATH");
    std::env::set_var(
        "CHARIOX_CAPABILITY_ISOLATION_ROOT",
        format!(
            "/{}",
            "c".repeat(crate::managed_context::transfer::MAX_IMPORT_RECEIPT_BYTES)
        ),
    );
    std::env::set_var("CHARIOX_MANAGED_VAULT_PATH", "/managed-vault.json");
    let destination = fixture.root.join("must-not-publish");
    let request = ManagedContextPackageApplicationRequest {
        transfer_id: "ctx_receipt_capacity".to_string(),
        package_path: exported.package_path,
        expected_package_sha256: exported.package_sha256,
        expected_binding: binding,
        development_destination_root: destination.clone(),
        target_private_key: "unused-before-preflight".to_string(),
        context_import_target: None,
        provider_account_target: None,
        git_credential_target: None,
        event_connection_target: None,
    };
    let error = apply_managed_context_package(request)
        .expect_err("oversized durable receipt must fail before publication");
    match prior_capability_root {
        Some(value) => std::env::set_var("CHARIOX_CAPABILITY_ISOLATION_ROOT", value),
        None => std::env::remove_var("CHARIOX_CAPABILITY_ISOLATION_ROOT"),
    }
    match prior_vault_path {
        Some(value) => std::env::set_var("CHARIOX_MANAGED_VAULT_PATH", value),
        None => std::env::remove_var("CHARIOX_MANAGED_VAULT_PATH"),
    }
    assert!(matches!(
        error,
        DaemonError::ManagedContext {
            code: "invalid_managed_context",
            retryable: false,
            ..
        }
    ));
    assert!(!destination.exists());
    fixture.cleanup();
}

#[test]
fn package_rejects_a_different_authenticated_binding() {
    let fixture = PackageFixture::new("binding");
    let exported =
        export_managed_context_package(fixture.export_request(ManagedContextPackageKernel::Empty))
            .expect("export package");
    let mut request = fixture.import_request(&exported);
    request.expected_binding.target_environment_id = "environment-other".to_string();
    let error = extract_managed_context_package(request).expect_err("binding mismatch must fail");
    assert!(matches!(
        error,
        DaemonError::ManagedContext {
            code: "invalid_managed_context",
            retryable: false,
            ..
        }
    ));
    fixture.cleanup();
}

#[test]
fn package_rejects_a_substituted_workspace_selection_before_publication() {
    let fixture = PackageFixture::new("workspace-binding");
    let exported =
        export_managed_context_package(fixture.export_request(ManagedContextPackageKernel::Empty))
            .expect("export package");
    let mut request = fixture.import_request(&exported);
    let ManagedContextDevelopmentSelection::SourceProjects { projects } =
        &mut request.expected_binding.plan.development
    else {
        panic!("fixture must select source development")
    };
    let repositories = &mut projects[0].repositories;
    repositories[0].workspace_id = "workspace-substituted".to_string();
    let error = extract_managed_context_package(request)
        .expect_err("substituted Workspace selection must fail");
    assert!(matches!(
        error,
        DaemonError::ManagedContext {
            code: "invalid_managed_context",
            retryable: false,
            ..
        }
    ));
    fixture.cleanup();
}

#[test]
fn package_rejects_mutation_after_outer_digest_is_fixed() {
    let fixture = PackageFixture::new("mutation");
    let exported =
        export_managed_context_package(fixture.export_request(ManagedContextPackageKernel::Empty))
            .expect("export package");
    let mut bytes = fs::read(&exported.package_path).expect("read package");
    let index = bytes.len() / 2;
    bytes[index] ^= 1;
    fs::write(&exported.package_path, bytes).expect("mutate package in place");
    let error = extract_managed_context_package(fixture.import_request(&exported))
        .expect_err("mutated package must fail");
    assert!(matches!(
        error,
        DaemonError::ManagedContext {
            code: "invalid_managed_context",
            retryable: false,
            ..
        }
    ));
    fixture.cleanup();
}

struct PackageFixture {
    root: PathBuf,
    development_path: PathBuf,
    development_bytes: Vec<u8>,
    binding: ManagedContextPackageBinding,
}

fn git(root: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("run git fixture command");
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
}

impl PackageFixture {
    fn new(label: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "chariox-managed-context-package-{label}-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir_all(&root).expect("create package fixture");
        let development_path = root.join("development.tar.gz");
        let development_bytes = b"bounded-development-archive".to_vec();
        fs::write(&development_path, &development_bytes).expect("write development fixture");
        Self {
            root,
            development_path,
            development_bytes,
            binding: ManagedContextPackageBinding {
                plan: ManagedContextPlanBinding {
                    destination: None,
                    context_id: "context-1".to_string(),
                    plan_digest: format!("sha256:{}", "1".repeat(64)),
                    kernel_context: ManagedContextKernelSelection::Empty,
                    development: ManagedContextDevelopmentSelection::SourceProjects {
                        projects: vec![
                            crate::managed_context::package::ManagedContextSourceProject {
                                project_id: "project-1".to_string(),
                                repositories: vec![DevelopmentSourceRepositoryBinding {
                                    role: DevelopmentRepositoryRole::Primary,
                                    workspace_id: "workspace-1".to_string(),
                                    worktree_id: None,
                                }],
                            },
                        ],
                    },
                    provider_accounts: ManagedContextProviderAccountSelection::None,
                    git_credentials: ManagedContextGitCredentialSelection::None,
                    event_connections: Default::default(),
                },
                target_environment_id: "environment-1".to_string(),
                source_kernel_id: "source-kernel-1".to_string(),
                source_key_thumbprint: "a".repeat(64),
                target_kernel_id: "target-kernel-1".to_string(),
                target_key_thumbprint: "b".repeat(64),
            },
        }
    }

    fn export_request(
        &self,
        kernel_context: ManagedContextPackageKernel,
    ) -> ManagedContextPackageExportRequest {
        let mut plan = self.binding.plan.clone();
        plan.kernel_context = match &kernel_context {
            ManagedContextPackageKernel::Empty => ManagedContextKernelSelection::Empty,
            ManagedContextPackageKernel::FromKernel(_) => {
                ManagedContextKernelSelection::SourceKernel
            }
        };
        ManagedContextPackageExportRequest {
            plan,
            target_environment_id: self.binding.target_environment_id.clone(),
            source_kernel_id: self.binding.source_kernel_id.clone(),
            source_key_thumbprint: self.binding.source_key_thumbprint.clone(),
            target_kernel_id: self.binding.target_kernel_id.clone(),
            target_key_thumbprint: self.binding.target_key_thumbprint.clone(),
            development: ManagedContextPackageDevelopment::FromSource {
                archives: vec![
                    crate::managed_context::package::ManagedContextPackageDevelopmentArchive {
                        archive_path: self.development_path.clone(),
                        archive_sha256: sha256_bytes(&self.development_bytes),
                    },
                ],
            },
            kernel_context,
            provider_accounts: ManagedContextPackageProviderAccounts::None,
            git_credentials: ManagedContextPackageGitCredentials::None,
            event_connections: Default::default(),
            package_path: self.root.join("context.chariox"),
        }
    }

    fn import_request(
        &self,
        exported: &ManagedContextPackageExportResult,
    ) -> ManagedContextPackageImportRequest {
        ManagedContextPackageImportRequest {
            package_path: exported.package_path.clone(),
            expected_package_sha256: exported.package_sha256.clone(),
            expected_binding: ManagedContextPackageBinding {
                plan: exported.plan.clone(),
                ..self.binding.clone()
            },
        }
    }

    fn kernel_snapshot(&self) -> KernelContextSnapshot {
        KernelContextSnapshot {
            payload: KernelContextPayload {
                schema_version: 1,
                context_id: self.binding.plan.context_id.clone(),
                source_kernel_id: self.binding.source_kernel_id.clone(),
                source_key_thumbprint: self.binding.source_key_thumbprint.clone(),
                target_kernel_id: self.binding.target_kernel_id.clone(),
                target_key_thumbprint: self.binding.target_key_thumbprint.clone(),
                compatibility: KernelContextCompatibility {
                    source_kernel_version: "0.1.0".to_string(),
                    local_daemon_protocol_version: crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
                    relay_peer_protocol_version:
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                },
                extensions: Vec::new(),
                dependencies: Vec::new(),
                vault: Some(crate::secret::TransferredVaultSnapshot {
                    schema_version: 1,
                    context_id: self.binding.plan.context_id.clone(),
                    source_kernel_id: self.binding.source_kernel_id.clone(),
                    source_key_thumbprint: self.binding.source_key_thumbprint.clone(),
                    target_kernel_id: self.binding.target_kernel_id.clone(),
                    target_key_thumbprint: self.binding.target_key_thumbprint.clone(),
                    vault_sha256: "c".repeat(64),
                    vault_size_bytes: 1,
                    vault_file_base64: "AA==".to_string(),
                    sealed_unlock_key: chariox_relay::protocol::EncryptedRelayPayload {
                        sender_public_key: "sender".to_string(),
                        nonce: "nonce".to_string(),
                        ciphertext: "ciphertext".to_string(),
                    },
                }),
            },
            snapshot_sha256: "d".repeat(64),
        }
    }

    fn cleanup(&self) {
        fs::remove_dir_all(&self.root).expect("remove package fixture");
    }
}

// MP-08 / MP-10 / MP-11: Native-default fixture migration must never use runner profiles.
struct FixtureProviderHomes(Vec<(&'static str, Option<std::ffi::OsString>)>);
impl FixtureProviderHomes {
    fn new(home: &Path) -> Self {
        let mut previous = Vec::new();
        for (name, suffix) in [
            ("CODEX_HOME", ".codex"),
            ("CLAUDE_CONFIG_DIR", ".claude"),
            ("XDG_CONFIG_HOME", ".config"),
            ("XDG_DATA_HOME", ".local/share"),
            ("XDG_STATE_HOME", ".local/state"),
            ("OPENCODE_CONFIG_DIR", ".config/opencode"),
        ] {
            previous.push((name, std::env::var_os(name)));
            std::env::set_var(name, home.join(suffix));
        }
        Self(previous)
    }
}
impl Drop for FixtureProviderHomes {
    fn drop(&mut self) {
        for (name, previous) in self.0.drain(..) {
            match previous {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
    }
}

const SOURCE_OWNER: &str = "owner-source";
const TARGET_OWNER: &str = "owner-target";

fn event_registry(root: &Path, name: &str) -> crate::event_connection::EventConnectionRegistry {
    fs::create_dir_all(root.join(name)).expect("create registry directory");
    crate::event_connection::EventConnectionRegistry::new(
        crate::durable_state::DurableKernelStateStore::open(root.join(name).join("state.sqlite3"))
            .expect("open durable state"),
    )
}

fn seed_connection(
    registry: &crate::event_connection::EventConnectionRegistry,
    owner: &str,
    connection_id: &str,
    event_owner_id: &str,
    status: crate::local::EventConnectionStatus,
) {
    registry
        .upsert(
            owner,
            event_owner_id,
            chariox_event_protocol::AegsConnectionSummary {
                generator_id: "dev.chariox.github".to_string(),
                connection_id: connection_id.to_string(),
                status,
                metadata: serde_json::json!({}),
                expires_at_ms: None,
                updated_at_ms: 1,
            },
        )
        .expect("seed connection");
}

fn event_selection(ids: &[&str]) -> ManagedContextEventConnectionSelection {
    ManagedContextEventConnectionSelection::Selected {
        connection_ids: ids.iter().map(|id| id.to_string()).collect(),
    }
}

/// An owner-managed fixture that moves nothing but event connections.
fn event_connection_fixture(label: &str, ids: &[&str]) -> PackageFixture {
    let mut fixture = PackageFixture::new(label);
    fixture.binding.plan.destination = Some(
        crate::managed_context::owner_managed::OwnerManagedDestination::OwnerManagedMachine {
            machine_id: "target-machine-1".to_string(),
            kernel_id: fixture.binding.target_kernel_id.clone(),
        },
    );
    fixture.binding.target_environment_id = String::new();
    fixture.binding.plan.development = ManagedContextDevelopmentSelection::Empty;
    fixture.binding.plan.event_connections = event_selection(ids);
    fixture
}

fn event_export_request(
    fixture: &PackageFixture,
    source: &crate::event_connection::EventConnectionRegistry,
) -> Result<ManagedContextPackageExportRequest, DaemonError> {
    let records = event_connections::export_selected(
        &fixture.binding.plan.event_connections,
        source,
        SOURCE_OWNER,
    )?;
    let mut export = fixture.export_request(ManagedContextPackageKernel::Empty);
    export.development = ManagedContextPackageDevelopment::Empty;
    export.event_connections = ManagedContextPackageEventConnections::Selected { records };
    Ok(export)
}

fn event_apply_request(
    fixture: &PackageFixture,
    exported: &ManagedContextPackageExportResult,
    target: &crate::event_connection::EventConnectionRegistry,
) -> ManagedContextPackageApplicationRequest {
    ManagedContextPackageApplicationRequest {
        transfer_id: "ctx_event_connections".to_string(),
        package_path: exported.package_path.clone(),
        expected_package_sha256: exported.package_sha256.clone(),
        expected_binding: ManagedContextPackageBinding {
            plan: exported.plan.clone(),
            ..fixture.binding.clone()
        },
        development_destination_root: fixture.root.join("unused-development"),
        target_private_key: "unused-for-empty-context".to_string(),
        context_import_target: None,
        provider_account_target: None,
        git_credential_target: None,
        event_connection_target: Some(ManagedContextEventConnectionImportTarget {
            registry: target.clone(),
            owner_user_id: TARGET_OWNER.to_string(),
        }),
    }
}

#[test]
fn event_connection_package_gives_a_second_kernel_the_same_connections() {
    let fixture = event_connection_fixture("event-connections", &["connection-a", "connection-b"]);
    let source = event_registry(&fixture.root, "source");
    let target = event_registry(&fixture.root, "target");
    for (connection_id, event_owner_id) in [
        ("connection-a", "event-owner-secret-a"),
        ("connection-b", "event-owner-secret-b"),
        ("connection-unselected", "event-owner-secret-c"),
    ] {
        seed_connection(
            &source,
            SOURCE_OWNER,
            connection_id,
            event_owner_id,
            crate::local::EventConnectionStatus::Ready,
        );
    }
    let export = event_export_request(&fixture, &source).expect("export selected connections");
    assert!(
        !format!("{export:?}").contains("event-owner-secret"),
        "the event owner id must not appear in Debug output"
    );
    let exported = export_managed_context_package(export).expect("export event connections");

    let receipt = apply_managed_context_package(event_apply_request(&fixture, &exported, &target))
        .expect("apply event connections");

    for (connection_id, event_owner_id) in [
        ("connection-a", "event-owner-secret-a"),
        ("connection-b", "event-owner-secret-b"),
    ] {
        assert_eq!(
            target
                .connection_event_owner_id(TARGET_OWNER, connection_id)
                .expect("read target owner id")
                .as_deref(),
            Some(event_owner_id)
        );
        assert_eq!(
            target
                .get(TARGET_OWNER, connection_id)
                .expect("read target connection")
                .expect("target holds the connection")
                .status,
            crate::local::EventConnectionStatus::Ready
        );
    }
    assert!(target
        .get(TARGET_OWNER, "connection-unselected")
        .expect("read unselected connection")
        .is_none());
    let ManagedContextImportedEventConnections::Selected { connections } =
        &receipt.event_connections
    else {
        panic!("selected event connections became None")
    };
    assert_eq!(
        connections
            .iter()
            .map(|connection| connection.connection_id.as_str())
            .collect::<Vec<_>>(),
        ["connection-a", "connection-b"]
    );
    let serialized = serde_json::to_string(&receipt).expect("serialize receipt");
    assert!(!serialized.contains("event-owner-secret"));
    assert!(!format!("{receipt:?}").contains("event-owner-secret"));
    fixture.cleanup();
}

#[test]
fn event_connection_import_refuses_a_different_record_and_keeps_an_identical_one() {
    let fixture = event_connection_fixture("event-conflict", &["connection-a", "connection-b"]);
    let source = event_registry(&fixture.root, "source");
    let target = event_registry(&fixture.root, "target");
    for (connection_id, event_owner_id) in [
        ("connection-a", "event-owner-secret-a"),
        ("connection-b", "event-owner-secret-b"),
    ] {
        seed_connection(
            &source,
            SOURCE_OWNER,
            connection_id,
            event_owner_id,
            crate::local::EventConnectionStatus::Ready,
        );
    }
    let exported = export_managed_context_package(
        event_export_request(&fixture, &source).expect("export selected connections"),
    )
    .expect("export event connections");

    // Another record already uses connection-a: nothing is imported, nothing changes.
    seed_connection(
        &target,
        TARGET_OWNER,
        "connection-a",
        "event-owner-other",
        crate::local::EventConnectionStatus::Ready,
    );
    let error = apply_managed_context_package(event_apply_request(&fixture, &exported, &target))
        .expect_err("a different record under the same connection id must be refused");
    let DaemonError::ManagedContext {
        code, retryable, ..
    } = &error
    else {
        panic!("conflict must be a managed-context error")
    };
    assert_eq!(*code, "event_connection_conflict");
    assert!(!retryable);
    assert!(!error.to_string().contains("event-owner"));
    assert_eq!(
        target
            .connection_event_owner_id(TARGET_OWNER, "connection-a")
            .expect("read owner id")
            .as_deref(),
        Some("event-owner-other")
    );
    assert!(target
        .get(TARGET_OWNER, "connection-b")
        .expect("read connection-b")
        .is_none());

    // The identical record is kept, so replaying the import succeeds.
    assert!(target.remove(TARGET_OWNER, "connection-a").expect("remove"));
    seed_connection(
        &target,
        TARGET_OWNER,
        "connection-a",
        "event-owner-secret-a",
        crate::local::EventConnectionStatus::Ready,
    );
    let receipt = apply_managed_context_package(event_apply_request(&fixture, &exported, &target))
        .expect("identical record is idempotent");
    let ManagedContextImportedEventConnections::Selected { connections } =
        &receipt.event_connections
    else {
        panic!("selected event connections became None")
    };
    assert_eq!(
        connections
            .iter()
            .map(|connection| (connection.connection_id.as_str(), connection.created))
            .collect::<Vec<_>>(),
        [("connection-a", false), ("connection-b", true)]
    );

    // A rollback removes only the record this import created.
    let target_handle = ManagedContextEventConnectionImportTarget {
        registry: target.clone(),
        owner_user_id: TARGET_OWNER.to_string(),
    };
    rollback_managed_context_package_application(
        &receipt,
        "unused-for-empty-context",
        None,
        None,
        Some(&target_handle),
    )
    .expect("roll back event connections");
    assert!(target
        .get(TARGET_OWNER, "connection-a")
        .expect("read connection-a")
        .is_some());
    assert!(target
        .get(TARGET_OWNER, "connection-b")
        .expect("read connection-b")
        .is_none());
    fixture.cleanup();
}

#[test]
fn event_connection_rollback_after_a_restart_removes_the_record_the_import_created() {
    let fixture = event_connection_fixture("event-restart", &["connection-a"]);
    let source = event_registry(&fixture.root, "source");
    seed_connection(
        &source,
        SOURCE_OWNER,
        "connection-a",
        "event-owner-secret-a",
        crate::local::EventConnectionStatus::Ready,
    );
    let exported = export_managed_context_package(
        event_export_request(&fixture, &source).expect("export selected connection"),
    )
    .expect("export event connections");

    // The first run imports the record, then Cloud fails retryably and the kernel restarts.
    let before_restart = event_registry(&fixture.root, "target");
    let first =
        apply_managed_context_package(event_apply_request(&fixture, &exported, &before_restart))
            .expect("first run imports the record");
    drop(first);
    drop(before_restart);

    // The re-claimed run applies again on the restarted kernel, then Cloud rejects it.
    let after_restart = event_registry(&fixture.root, "target");
    let rerun =
        apply_managed_context_package(event_apply_request(&fixture, &exported, &after_restart))
            .expect("the re-claimed run applies again");
    rollback_managed_context_package_application(
        &rerun,
        "unused-for-empty-context",
        None,
        None,
        Some(&ManagedContextEventConnectionImportTarget {
            registry: after_restart.clone(),
            owner_user_id: TARGET_OWNER.to_string(),
        }),
    )
    .expect("roll back the rejected import");

    assert!(
        after_restart
            .get(TARGET_OWNER, "connection-a")
            .expect("read connection-a")
            .is_none(),
        "the import created the record, so a rejected transfer must not leave the event owner id behind"
    );
    fixture.cleanup();
}

#[test]
fn event_connection_export_refuses_a_connection_that_cannot_be_copied() {
    let fixture = event_connection_fixture("event-preflight", &["connection-a"]);
    let source = event_registry(&fixture.root, "source");
    let refusal = |selection: &[&str]| match event_connections::export_selected(
        &event_selection(selection),
        &source,
        SOURCE_OWNER,
    ) {
        Err(DaemonError::ManagedContext {
            code, retryable, ..
        }) => {
            assert!(!retryable);
            code
        }
        other => panic!("expected a typed refusal, got {other:?}"),
    };
    assert_eq!(refusal(&["connection-a"]), "event_connection_not_found");
    seed_connection(
        &source,
        SOURCE_OWNER,
        "connection-a",
        "event-owner-secret-a",
        crate::local::EventConnectionStatus::Pending,
    );
    assert_eq!(refusal(&["connection-a"]), "event_connection_not_ready");
    seed_connection(
        &source,
        SOURCE_OWNER,
        "connection-a",
        "",
        crate::local::EventConnectionStatus::Ready,
    );
    assert_eq!(refusal(&["connection-a"]), "event_connection_not_ready");
    assert!(
        !fixture.root.join("context.chariox").exists(),
        "a refused selection must not write a package"
    );
    fixture.cleanup();
}

#[test]
fn event_connection_package_rejects_a_selection_that_differs_from_the_plan() {
    let fixture = event_connection_fixture("event-tamper", &["connection-a", "connection-b"]);
    let source = event_registry(&fixture.root, "source");
    for (connection_id, event_owner_id) in [
        ("connection-a", "event-owner-secret-a"),
        ("connection-b", "event-owner-secret-b"),
    ] {
        seed_connection(
            &source,
            SOURCE_OWNER,
            connection_id,
            event_owner_id,
            crate::local::EventConnectionStatus::Ready,
        );
    }
    let exported = export_managed_context_package(
        event_export_request(&fixture, &source).expect("export selected connections"),
    )
    .expect("export event connections");
    // The plan binding names a different selection than the package manifest.
    let mut request = fixture.import_request(&exported);
    request.expected_binding.plan.event_connections = event_selection(&["connection-a"]);
    assert!(extract_managed_context_package(request).is_err());
    let mut request = fixture.import_request(&exported);
    request.expected_binding.plan.event_connections = ManagedContextEventConnectionSelection::None;
    assert!(extract_managed_context_package(request).is_err());
    // A flipped byte in the component breaks the manifest digest.
    let mut bytes = fs::read(&exported.package_path).expect("read package");
    let index = bytes.len() - PACKAGE_TRAILER.len() - 4;
    bytes[index] ^= 1;
    fs::write(&exported.package_path, bytes).expect("mutate package");
    assert!(extract_managed_context_package(fixture.import_request(&exported)).is_err());
    // The exporter will not build a package whose component and plan disagree.
    let mut mismatched = event_export_request(&fixture, &source).expect("export request");
    mismatched.plan.event_connections = event_selection(&["connection-a"]);
    mismatched.package_path = fixture.root.join("mismatched.chariox");
    assert!(export_managed_context_package(mismatched).is_err());
    let mut omitted = event_export_request(&fixture, &source).expect("export request");
    omitted.event_connections = ManagedContextPackageEventConnections::None;
    omitted.package_path = fixture.root.join("omitted.chariox");
    assert!(export_managed_context_package(omitted).is_err());
    fixture.cleanup();
}

#[test]
fn event_connections_need_an_owner_managed_destination() {
    let mut fixture = event_connection_fixture("event-destination", &["connection-a"]);
    fixture.binding.plan.destination = None;
    fixture.binding.target_environment_id = "environment-1".to_string();
    let source = event_registry(&fixture.root, "source");
    seed_connection(
        &source,
        SOURCE_OWNER,
        "connection-a",
        "event-owner-secret-a",
        crate::local::EventConnectionStatus::Ready,
    );
    assert!(export_managed_context_package(
        event_export_request(&fixture, &source).expect("export request")
    )
    .is_err());
    fixture.cleanup();
}

fn config_of_cloud_user(cloud_user_id: &str) -> crate::DaemonConfig {
    let mut config = crate::DaemonConfig::for_tests();
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        user_id: cloud_user_id.to_string(),
        ..Default::default()
    });
    config
}

/// Copies one ready connection from `from` to `to` the way the transfer does:
/// the source resolves the caller, the target resolves the owner it imports for.
fn copy_connection(
    fixture: &PackageFixture,
    package_name: &str,
    from: (
        &crate::event_connection::EventConnectionRegistry,
        &crate::DaemonConfig,
        &str,
    ),
    to: (
        &crate::event_connection::EventConnectionRegistry,
        &crate::DaemonConfig,
        &str,
    ),
) {
    let source = crate::managed_context::outbound_service::EventConnectionSource::new(
        from.0.clone(),
        from.1,
        from.2,
    );
    let records = event_connections::export_selected(
        &fixture.binding.plan.event_connections,
        &source.registry,
        &source.owner_user_id,
    )
    .expect("export the record");
    let mut export = fixture.export_request(ManagedContextPackageKernel::Empty);
    export.development = ManagedContextPackageDevelopment::Empty;
    export.event_connections = ManagedContextPackageEventConnections::Selected { records };
    export.package_path = fixture.root.join(package_name);
    let exported = export_managed_context_package(export).expect("package the record");
    let mut request = event_apply_request(fixture, &exported, to.0);
    request.event_connection_target = Some(ManagedContextEventConnectionImportTarget::new(
        to.0.clone(),
        to.1,
        to.2,
    ));
    apply_managed_context_package(request).expect("import the record");
}

#[test]
fn a_copy_between_kernels_of_different_cloud_ids_stays_the_local_users_connection() {
    let fixture = event_connection_fixture("event-alias", &["connection-a"]);
    let local = crate::session::DEFAULT_LOCAL_USER_ID;
    let (config_a, config_b) = (
        config_of_cloud_user("cloud-a"),
        config_of_cloud_user("cloud-b"),
    );
    let (kernel_a, kernel_b) = (
        event_registry(&fixture.root, "kernel-a"),
        event_registry(&fixture.root, "kernel-b"),
    );
    // Made through the local CLI on A (the `local` user), moved by A's Cloud
    // owner, it is the `local` user's connection on B.
    seed_connection(
        &kernel_a,
        local,
        "connection-a",
        "event-owner-secret-a",
        crate::local::EventConnectionStatus::Ready,
    );
    copy_connection(
        &fixture,
        "a-to-b.chariox",
        (&kernel_a, &config_a, "cloud-a"),
        (&kernel_b, &config_b, "cloud-b"),
    );
    let on_b = kernel_b
        .get(local, "connection-a")
        .expect("read B")
        .expect("the local CLI on B lists the copy");
    assert_eq!(on_b.status, crate::local::EventConnectionStatus::Ready);
    assert_eq!(
        kernel_b
            .connection_event_owner_id(local, "connection-a")
            .unwrap()
            .as_deref(),
        Some("event-owner-secret-a")
    );
    assert!(
        kernel_b.get("cloud-b", "connection-a").unwrap().is_none()
            && kernel_b.get("cloud-a", "connection-a").unwrap().is_none(),
        "the record is not kept under any Cloud id"
    );
    // The reverse: made on B, moved back by the local CLI of B to A.
    seed_connection(
        &kernel_b,
        local,
        "connection-a",
        "event-owner-secret-a",
        crate::local::EventConnectionStatus::Ready,
    );
    assert!(kernel_a.remove(local, "connection-a").unwrap());
    copy_connection(
        &fixture,
        "b-to-a.chariox",
        (&kernel_b, &config_b, local),
        (&kernel_a, &config_a, "cloud-a"),
    );
    assert!(kernel_a.get(local, "connection-a").unwrap().is_some());
    // Another user of the kernel is not the owner, so it neither exports nor holds it.
    let outsider = crate::managed_context::outbound_service::EventConnectionSource::new(
        kernel_b.clone(),
        &config_b,
        "collaborator",
    );
    assert!(event_connections::export_selected(
        &fixture.binding.plan.event_connections,
        &outsider.registry,
        &outsider.owner_user_id,
    )
    .is_err());
    assert!(kernel_b
        .get("collaborator", "connection-a")
        .unwrap()
        .is_none());
    fixture.cleanup();
}

/// Driven by the two-kernel proof (`GHOWNER.md` section 4): kernel A installs a
/// connection at a loopback event service through its local CLI path, A's Cloud
/// owner moves the record to kernel B (its own registry, another Cloud user)
/// through the real package export and import, B reads it from the event
/// service and lists it through its own local CLI path. The owner ids go to a
/// private file for the proof script (never printed).
#[test]
#[ignore = "driven by the two-kernel proof, which supplies the loopback event service"]
fn two_kernel_proof_driver() {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;

    let aegs_url = std::env::var("GHOWNER_PROOF_AEGS_URL").expect("event service url");
    let owners_file = std::env::var("GHOWNER_PROOF_OWNERS_FILE").expect("owners file");
    let kernel_config = |cloud_user_id: &str| {
        let mut config = config_of_cloud_user(cloud_user_id);
        config.event_registry_url = Some("https://registry.invalid".to_string());
        config.event_generator_management_targets.insert(
            "dev.chariox.dummy".to_string(),
            crate::config::EventGeneratorManagementTarget {
                url: aegs_url.clone(),
                registry_discovered: false,
            },
        );
        config
    };
    let (config_a, config_b) = (kernel_config("cloud-a"), kernel_config("cloud-b"));
    let kernel_a =
        crate::local::test_support::LocalRouterTestHarness::with_config(config_a.clone());
    let kernel_b =
        crate::local::test_support::LocalRouterTestHarness::with_config(config_b.clone());
    kernel_a
        .dispatch(crate::local::LocalDaemonRequest::InstallEventConnection(
            crate::local::InstallEventConnectionRequest {
                generator_id: "dev.chariox.dummy".to_string(),
                return_url: None,
            },
        ))
        .expect("kernel A installs the connection");
    kernel_a.reconcile_pending_event_connections();
    let local = crate::session::DEFAULT_LOCAL_USER_ID;
    let list = |kernel: &crate::local::test_support::LocalRouterTestHarness| match kernel
        .dispatch(crate::local::LocalDaemonRequest::ListEventConnections(
            crate::local::ListEventConnectionsRequest {
                generator_id: None,
                cursor: None,
                limit: 50,
            },
        ))
        .expect("list through the local CLI path")
    {
        crate::local::LocalDaemonResponse::EventConnectionsPage { page } => page.connections,
        response => panic!("unexpected response: {response:?}"),
    };
    let connections = list(&kernel_a);
    assert_eq!(connections.len(), 1, "kernel A lists the new connection");
    let connection_id = connections[0].connection_id.clone();
    assert_eq!(
        connections[0].status,
        crate::local::EventConnectionStatus::Ready
    );
    assert!(list(&kernel_b).is_empty(), "kernel B holds nothing yet");

    let fixture = event_connection_fixture("proof", &[&connection_id]);
    let source = crate::managed_context::outbound_service::EventConnectionSource::new(
        kernel_a.runtime_state().event_connection_registry().clone(),
        &config_a,
        "cloud-a",
    );
    let records = event_connections::export_selected(
        &fixture.binding.plan.event_connections,
        &source.registry,
        &source.owner_user_id,
    )
    .expect("export kernel A's record");
    let mut export = fixture.export_request(ManagedContextPackageKernel::Empty);
    export.development = ManagedContextPackageDevelopment::Empty;
    export.event_connections = ManagedContextPackageEventConnections::Selected { records };
    let exported = export_managed_context_package(export).expect("package kernel A's record");
    let target = kernel_b.runtime_state().event_connection_registry().clone();
    let mut request = event_apply_request(&fixture, &exported, &target);
    request.event_connection_target = Some(ManagedContextEventConnectionImportTarget::new(
        target.clone(),
        &config_b,
        "cloud-b",
    ));
    apply_managed_context_package(request).expect("kernel B imports the record");
    kernel_b.load_imported_event_connections(local, std::slice::from_ref(&connection_id));

    let on_b = list(&kernel_b);
    assert_eq!(on_b.len(), 1, "kernel B's local CLI lists the copy");
    assert_eq!(on_b[0].connection_id, connection_id);
    assert_eq!(on_b[0].status, crate::local::EventConnectionStatus::Ready);
    let on_a = list(&kernel_a);
    assert_eq!(on_b[0].scopes, on_a[0].scopes, "B shows A's scopes");
    assert_eq!(on_b[0].metadata, on_a[0].metadata, "B shows A's metadata");
    let owner_a = kernel_a
        .runtime_state()
        .event_connection_registry()
        .connection_event_owner_id(local, &connection_id)
        .unwrap()
        .expect("kernel A's owner");
    let owner_b = target
        .connection_event_owner_id(local, &connection_id)
        .unwrap()
        .expect("kernel B's owner");
    assert_eq!(owner_a, owner_b, "the copy resolves the same owner");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(owners_file)
        .expect("create the private owners file");
    write!(
        file,
        "{}",
        serde_json::json!({
            "connection_id": connection_id,
            "owner_a": owner_a,
            "owner_b": owner_b,
            "b_local_cli_lists_it": true,
            "b_status_via_local_cli": format!("{:?}", on_b[0].status),
            "b_scopes_equal_a": on_b[0].scopes == on_a[0].scopes,
            "b_cloud_id_space_empty": target.get("cloud-b", &connection_id).unwrap().is_none(),
        })
    )
    .expect("write owners");
    fixture.cleanup();
}

const TRANSFER_A: &str = "ctx_transfer_a";
const TRANSFER_B: &str = "ctx_transfer_b";

/// Two owner-managed transfers to one kernel that share a connection record.
struct SharedConnectionTransfers {
    fixture: PackageFixture,
    target: crate::event_connection::EventConnectionRegistry,
    import_target: ManagedContextEventConnectionImportTarget,
    records: Vec<event_connections::EventConnectionRecord>,
}

impl SharedConnectionTransfers {
    fn new(label: &str) -> Self {
        let fixture = event_connection_fixture(label, &["connection-a"]);
        let source = event_registry(&fixture.root, "source");
        let target = event_registry(&fixture.root, "target");
        seed_connection(
            &source,
            SOURCE_OWNER,
            "connection-a",
            "event-owner-secret-a",
            crate::local::EventConnectionStatus::Ready,
        );
        let records = event_connections::export_selected(
            &fixture.binding.plan.event_connections,
            &source,
            SOURCE_OWNER,
        )
        .expect("export selected connection");
        let import_target = ManagedContextEventConnectionImportTarget {
            registry: target.clone(),
            owner_user_id: TARGET_OWNER.to_string(),
        };
        Self {
            fixture,
            target,
            import_target,
            records,
        }
    }

    fn holds_connection(&self) -> bool {
        self.target
            .get(TARGET_OWNER, "connection-a")
            .expect("read target connection")
            .is_some()
    }
}

#[test]
fn event_connection_rollback_keeps_a_record_a_completed_transfer_reused() {
    let shared = SharedConnectionTransfers::new("event-shared-rollback");

    // A installs the record and is still importing other components when B
    // finds the identical record, reuses it and completes.
    let transfer_a = event_connections::import(&shared.import_target, TRANSFER_A, &shared.records)
        .expect("transfer A imports");
    let transfer_b = event_connections::import(&shared.import_target, TRANSFER_B, &shared.records)
        .expect("transfer B reuses the record");
    assert!(transfer_a[0].created);
    assert!(!transfer_b[0].created);

    event_connections::rollback(&shared.import_target, TRANSFER_A, &transfer_a)
        .expect("transfer A fails");

    assert!(
        shared.holds_connection(),
        "B completed with this connection; A's rollback must not remove it"
    );
    shared.fixture.cleanup();
}

#[test]
fn event_connection_rollback_removes_the_record_once_no_transfer_relies_on_it() {
    let shared = SharedConnectionTransfers::new("event-shared-both-fail");
    let transfer_a = event_connections::import(&shared.import_target, TRANSFER_A, &shared.records)
        .expect("transfer A imports");
    let transfer_b = event_connections::import(&shared.import_target, TRANSFER_B, &shared.records)
        .expect("transfer B reuses the record");

    event_connections::rollback(&shared.import_target, TRANSFER_A, &transfer_a)
        .expect("transfer A fails");
    assert!(shared.holds_connection(), "B still relies on the record");
    event_connections::rollback(&shared.import_target, TRANSFER_B, &transfer_b)
        .expect("transfer B fails");

    assert!(
        !shared.holds_connection(),
        "neither transfer completed, so the record they created must not stay behind"
    );
    shared.fixture.cleanup();
}

#[test]
fn event_connection_import_has_one_creator_when_two_transfers_race() {
    for round in 0..40 {
        let shared = SharedConnectionTransfers::new(&format!("event-race-{round}"));
        let barrier = std::sync::Barrier::new(2);
        let (barrier, shared_ref) = (&barrier, &shared);
        let receipts = std::thread::scope(|scope| {
            let imports = [TRANSFER_A, TRANSFER_B].map(|transfer_id| {
                scope.spawn(move || {
                    barrier.wait();
                    event_connections::import(
                        &shared_ref.import_target,
                        transfer_id,
                        &shared_ref.records,
                    )
                    .expect("transfer imports")
                })
            });
            imports
                .into_iter()
                .map(|import| import.join().expect("import thread"))
                .collect::<Vec<_>>()
        });
        let creators = receipts.iter().filter(|receipt| receipt[0].created).count();
        assert_eq!(
            creators, 1,
            "round {round}: exactly one transfer creates the record"
        );
        shared.fixture.cleanup();
    }
}

#[test]
fn event_connection_rollback_removes_a_record_its_own_rerun_still_holds() {
    let shared = SharedConnectionTransfers::new("event-rerun");
    let first = event_connections::import(&shared.import_target, TRANSFER_A, &shared.records)
        .expect("first run imports");
    // A retry of the same transfer finds its own record.
    let rerun = event_connections::import(&shared.import_target, TRANSFER_A, &shared.records)
        .expect("rerun reuses the record");
    assert!(first[0].created);
    assert!(!rerun[0].created);

    event_connections::rollback(&shared.import_target, TRANSFER_A, &rerun).expect("rerun fails");

    assert!(!shared.holds_connection());
    shared.fixture.cleanup();
}

#[test]
fn event_connection_rollback_keeps_a_record_whose_creating_transfer_completed() {
    let shared = SharedConnectionTransfers::new("event-completed");
    let created = event_connections::import(&shared.import_target, TRANSFER_A, &shared.records)
        .expect("transfer A imports");
    assert!(created[0].created);
    event_connections::complete(&shared.import_target, TRANSFER_A).expect("transfer A completes");
    assert_eq!(
        shared
            .target
            .import_claims(TARGET_OWNER, "connection-a")
            .expect("read import claims"),
        None,
        "a completed transfer leaves no claim on the record it created"
    );

    // The record is the owner's now, after a restart as before it.
    let restarted = event_registry(&shared.fixture.root, "target");
    let import_target = ManagedContextEventConnectionImportTarget {
        registry: restarted.clone(),
        owner_user_id: TARGET_OWNER.to_string(),
    };
    let reused = event_connections::import(&import_target, TRANSFER_B, &shared.records)
        .expect("transfer B reuses the record");
    event_connections::rollback(&import_target, TRANSFER_B, &reused).expect("transfer B fails");
    event_connections::rollback(&import_target, TRANSFER_A, &created)
        .expect("a late rollback of the completed transfer");

    assert!(shared.holds_connection());
    shared.fixture.cleanup();
}

#[test]
fn event_connection_rollback_after_a_restart_waits_for_every_sharing_transfer() {
    let shared = SharedConnectionTransfers::new("event-restart-shared");
    let transfer_a = event_connections::import(&shared.import_target, TRANSFER_A, &shared.records)
        .expect("transfer A imports");
    let transfer_b = event_connections::import(&shared.import_target, TRANSFER_B, &shared.records)
        .expect("transfer B reuses the record");

    let restarted = event_registry(&shared.fixture.root, "target");
    let import_target = ManagedContextEventConnectionImportTarget {
        registry: restarted.clone(),
        owner_user_id: TARGET_OWNER.to_string(),
    };
    event_connections::rollback(&import_target, TRANSFER_A, &transfer_a).expect("transfer A fails");
    assert!(
        restarted
            .get(TARGET_OWNER, "connection-a")
            .expect("read connection-a")
            .is_some(),
        "B still relies on the record after the restart"
    );
    event_connections::rollback(&import_target, TRANSFER_B, &transfer_b).expect("transfer B fails");

    assert!(restarted
        .get(TARGET_OWNER, "connection-a")
        .expect("read connection-a")
        .is_none());
    shared.fixture.cleanup();
}

/// A store written before the import ledger existed: the table is missing and
/// an earlier import left its record without a ledger row.
#[test]
fn event_connection_ledger_fills_lazily_on_a_store_from_before_it() {
    let shared = SharedConnectionTransfers::new("event-ledger-upgrade");
    seed_connection(
        &shared.target,
        TARGET_OWNER,
        "connection-a",
        "event-owner-secret-a",
        crate::local::EventConnectionStatus::Ready,
    );
    let state_path = shared.fixture.root.join("target").join("state.sqlite3");
    rusqlite::Connection::open(&state_path)
        .expect("open the store directly")
        .execute_batch("DROP TABLE event_connection_imports;")
        .expect("remove the ledger table");

    let upgraded = event_registry(&shared.fixture.root, "target");
    let import_target = ManagedContextEventConnectionImportTarget {
        registry: upgraded.clone(),
        owner_user_id: TARGET_OWNER.to_string(),
    };
    // The old record has no ledger row, so a rollback leaves it as before.
    let reused = event_connections::import(&import_target, TRANSFER_A, &shared.records)
        .expect("import on the upgraded store");
    assert!(!reused[0].created);
    event_connections::rollback(&import_target, TRANSFER_A, &reused).expect("rollback");
    assert!(upgraded
        .get(TARGET_OWNER, "connection-a")
        .expect("read connection-a")
        .is_some());

    // A record imported after the upgrade is in the ledger and goes with its rollback.
    upgraded
        .remove(TARGET_OWNER, "connection-a")
        .expect("the owner removes the old record");
    let created = event_connections::import(&import_target, TRANSFER_B, &shared.records)
        .expect("import after the upgrade");
    assert!(created[0].created);
    let restarted = event_registry(&shared.fixture.root, "target");
    event_connections::rollback(
        &ManagedContextEventConnectionImportTarget {
            registry: restarted.clone(),
            owner_user_id: TARGET_OWNER.to_string(),
        },
        TRANSFER_B,
        &created,
    )
    .expect("rollback after a restart");
    assert!(restarted
        .get(TARGET_OWNER, "connection-a")
        .expect("read connection-a")
        .is_none());
    shared.fixture.cleanup();
}

/// The previous release reads the same store back: its records decode without
/// the ledger, which only adds a table, an event kind and one record field.
#[test]
fn event_connection_ledger_store_restores_through_the_record_shape_alone() {
    let shared = SharedConnectionTransfers::new("event-ledger-rollback");
    let created = event_connections::import(&shared.import_target, TRANSFER_A, &shared.records)
        .expect("transfer A imports");
    event_connections::import(&shared.import_target, TRANSFER_B, &shared.records)
        .expect("transfer B joins");
    assert!(created[0].created);
    let state_path = shared.fixture.root.join("target").join("state.sqlite3");
    let store = crate::durable_state::DurableKernelStateStore::open(state_path.clone())
        .expect("reopen the store");
    let upserted = store
        .load_events_by_kind("event_connection.upserted")
        .expect("load connection events");
    assert!(upserted
        .iter()
        .any(|event| event.payload.get("imported_by_transfer_id").is_some()));
    for event in upserted {
        let fields = event.payload.as_object().expect("record object");
        let unknown = fields
            .keys()
            .filter(|key| {
                !matches!(
                    key.as_str(),
                    "owner_user_id" | "event_owner_id" | "connection" | "imported_by_transfer_id"
                )
            })
            .collect::<Vec<_>>();
        assert!(unknown.is_empty(), "unexpected record fields {unknown:?}");
    }
    drop(store);
    // The registry restores from the record events alone, as a kernel that
    // predates the ledger does.
    let restored = event_registry(&shared.fixture.root, "target");
    assert!(restored
        .get(TARGET_OWNER, "connection-a")
        .expect("records restore")
        .is_some());
    shared.fixture.cleanup();
}

#[test]
fn event_connection_rollback_leaves_a_record_the_owner_already_held() {
    let shared = SharedConnectionTransfers::new("event-owner-record");
    seed_connection(
        &shared.target,
        TARGET_OWNER,
        "connection-a",
        "event-owner-secret-a",
        crate::local::EventConnectionStatus::Ready,
    );
    let receipts = event_connections::import(&shared.import_target, TRANSFER_A, &shared.records)
        .expect("import reuses the owner's record");
    assert!(!receipts[0].created);

    event_connections::rollback(&shared.import_target, TRANSFER_A, &receipts)
        .expect("transfer fails");

    assert!(shared.holds_connection());
    shared.fixture.cleanup();
}

/// A managed kernel: control state in its own directory and repositories under the selected repository root.
struct ManagedRepositoryEnvironment(Vec<(&'static str, Option<std::ffi::OsString>)>);

impl ManagedRepositoryEnvironment {
    fn set(control_state: &Path, repository_root: &Path) -> Self {
        let values: [(&'static str, Option<&std::ffi::OsStr>); 3] = [
            (
                "CHARIOX_PUBLICATION_CONTROL_STATE_DIR",
                Some(control_state.as_os_str()),
            ),
            (
                crate::managed_bootstrap::MANAGED_REPOSITORY_ROOT_ENV,
                Some(repository_root.as_os_str()),
            ),
            ("CHARIOX_MANAGED_SLICE_PUBLICATION_ROOT", None),
        ];
        Self(
            values
                .into_iter()
                .map(|(name, value)| {
                    let previous = std::env::var_os(name);
                    match value {
                        Some(value) => std::env::set_var(name, value),
                        None => std::env::remove_var(name),
                    }
                    (name, previous)
                })
                .collect(),
        )
    }
}

impl Drop for ManagedRepositoryEnvironment {
    fn drop(&mut self) {
        for (name, previous) in self.0.drain(..) {
            match previous {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
    }
}
