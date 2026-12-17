use super::import::recover_development_context_publication;
use super::*;
use flate2::read::GzDecoder;
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(unix)]
#[path = "move_workspace_tests.rs"]
mod move_workspace;

struct TestEnvironmentVariableGuard {
    name: &'static str,
    previous: Option<std::ffi::OsString>,
}

impl TestEnvironmentVariableGuard {
    fn set(name: &'static str, value: Option<&std::ffi::OsStr>) -> Self {
        let previous = std::env::var_os(name);
        match value {
            Some(value) => std::env::set_var(name, value),
            None => std::env::remove_var(name),
        }
        Self { name, previous }
    }
}

impl Drop for TestEnvironmentVariableGuard {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => std::env::set_var(self.name, value),
            None => std::env::remove_var(self.name),
        }
    }
}

struct ManagedPublicationEnvGuard {
    _control_state: TestEnvironmentVariableGuard,
    _repository_root: TestEnvironmentVariableGuard,
    _slice_publication_root: TestEnvironmentVariableGuard,
}

impl ManagedPublicationEnvGuard {
    fn set(control_state: &Path, repository_root: &Path) -> Self {
        Self {
            _control_state: TestEnvironmentVariableGuard::set(
                "CHARIOX_PUBLICATION_CONTROL_STATE_DIR",
                Some(control_state.as_os_str()),
            ),
            _repository_root: TestEnvironmentVariableGuard::set(
                crate::managed_bootstrap::MANAGED_REPOSITORY_ROOT_ENV,
                Some(repository_root.as_os_str()),
            ),
            _slice_publication_root: TestEnvironmentVariableGuard::set(
                "CHARIOX_MANAGED_SLICE_PUBLICATION_ROOT",
                None,
            ),
        }
    }
}

#[test]
fn exports_plain_workspace_without_creating_git_metadata() {
    let root = test_root("plain-workspace");
    let _cleanup = PlainWorkspaceCleanup(root.clone());
    let workspace = root.join("office");
    fs::create_dir_all(workspace.join("documents/empty")).expect("create plain workspace");
    fs::write(workspace.join("notes.txt"), "office notes\n").expect("write plain file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            workspace.join("notes.txt"),
            fs::Permissions::from_mode(0o750),
        )
        .expect("make plain file executable");
    }
    fs::write(workspace.join(".env.local"), "EXCLUDED=fixture").unwrap();
    fs::write(workspace.join(".charioxignore"), "private.txt\n").unwrap();
    fs::write(workspace.join("private.txt"), "excluded fixture").unwrap();
    let result = export_development_context(DevelopmentContextExportRequest {
        project_id: "plain-project".to_string(),
        repositories: vec![DevelopmentRepositorySelection {
            workspace_id: workspace.display().to_string(),
            worktree_id: None,
            worktree_path: workspace.clone(),
            role: DevelopmentRepositoryRole::Primary,
        }],
        archive_path: root.join("plain.tar.gz"),
    })
    .expect("plain workspace export");
    assert!(!workspace.join(".git").exists());
    assert_eq!(result.manifest.schema_version, 3);
    assert_eq!(
        result.manifest.repositories[0].workspace_kind,
        DevelopmentWorkspaceKind::Directory
    );
    assert_eq!(result.manifest.repositories[0].target_directory, "office");
    assert!(result.manifest.repositories[0].bundle_path.is_empty());
    let request = DevelopmentContextImportRequest {
        archive_path: result.archive_path.clone(),
        expected_archive_sha256: result.archive_sha256,
        expected_project_id: "plain-project".into(),
        expected_source_repositories: None,
        destination_root: root.join("managed/plain-publication"),
    };
    let receipt =
        import_development_context_with_publication(request.clone(), "plain-publication".into())
            .unwrap();
    let destination = &receipt.repositories[0].destination_path;
    assert_eq!(
        fs::read_to_string(destination.join("notes.txt")).unwrap(),
        "office notes\n"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_ne!(
            fs::metadata(destination.join("notes.txt"))
                .unwrap()
                .permissions()
                .mode()
                & 0o111,
            0
        );
    }
    assert!(destination.join("documents/empty").is_dir());
    for excluded in [".git", ".env.local", "private.txt"] {
        assert!(!destination.join(excluded).exists());
    }
    assert_eq!(receipt.schema_version, 3);
    assert!(
        recover_development_context_publication(&request, "plain-publication")
            .unwrap()
            .is_some()
    );
    fs::remove_file(&result.archive_path).unwrap();
    let source = vec![DevelopmentSourceRepositoryBinding {
        role: DevelopmentRepositoryRole::Primary,
        workspace_id: workspace.display().to_string(),
        worktree_id: None,
    }];
    assert!(recover_pruned_mutable_development_context_publication(
        &root.join("managed"),
        "plain-project",
        &source
    )
    .unwrap()
    .is_some());
}

#[test]
fn exports_and_imports_git_and_directory_workspaces_together() {
    let root = test_root("mixed-workspaces");
    let _cleanup = PlainWorkspaceCleanup(root.clone());
    let repository = root.join("source-repository");
    let directory = root.join("source-directory");
    init_repository(&repository, "tracked.txt", "tracked fixture\n");
    fs::create_dir_all(directory.join("nested/empty")).expect("create directory workspace");
    fs::write(directory.join("nested/plain.txt"), "plain fixture\n")
        .expect("write directory workspace");
    let repository_head = git_text_test(&repository, &["rev-parse", "HEAD"]);

    let exported = export_development_context(DevelopmentContextExportRequest {
        project_id: "mixed-project".to_string(),
        repositories: vec![
            DevelopmentRepositorySelection {
                workspace_id: "git-workspace".into(),
                worktree_id: None,
                worktree_path: repository,
                role: DevelopmentRepositoryRole::Primary,
            },
            DevelopmentRepositorySelection {
                workspace_id: "directory-workspace".into(),
                worktree_id: None,
                worktree_path: directory,
                role: DevelopmentRepositoryRole::Supporting,
            },
        ],
        archive_path: root.join("mixed.tar.gz"),
    })
    .expect("export mixed workspaces");
    assert_eq!(exported.manifest.schema_version, 3);
    assert_eq!(
        exported
            .manifest
            .repositories
            .iter()
            .map(|entry| entry.workspace_kind)
            .collect::<Vec<_>>(),
        vec![
            DevelopmentWorkspaceKind::Git,
            DevelopmentWorkspaceKind::Directory
        ]
    );

    let request = DevelopmentContextImportRequest {
        archive_path: exported.archive_path,
        expected_archive_sha256: exported.archive_sha256,
        expected_project_id: "mixed-project".into(),
        expected_source_repositories: Some(vec![
            DevelopmentSourceRepositoryBinding {
                role: DevelopmentRepositoryRole::Primary,
                workspace_id: "git-workspace".into(),
                worktree_id: None,
            },
            DevelopmentSourceRepositoryBinding {
                role: DevelopmentRepositoryRole::Supporting,
                workspace_id: "directory-workspace".into(),
                worktree_id: None,
            },
        ]),
        destination_root: root.join("managed/mixed-publication"),
    };
    let receipt =
        import_development_context_with_publication(request.clone(), "mixed-publication".into())
            .expect("import mixed workspaces");
    assert_eq!(receipt.schema_version, 3);
    let imported_git = receipt
        .repositories
        .iter()
        .find(|entry| entry.workspace_kind == DevelopmentWorkspaceKind::Git)
        .expect("imported Git workspace");
    assert_eq!(imported_git.head_sha, repository_head);
    assert!(imported_git.destination_path.join(".git").is_dir());
    assert_eq!(
        fs::read_to_string(imported_git.destination_path.join("tracked.txt")).unwrap(),
        "tracked fixture\n"
    );
    let imported_directory = receipt
        .repositories
        .iter()
        .find(|entry| entry.workspace_kind == DevelopmentWorkspaceKind::Directory)
        .expect("imported directory workspace");
    assert!(imported_directory.head_sha.is_empty());
    assert!(!imported_directory.destination_path.join(".git").exists());
    assert!(imported_directory
        .destination_path
        .join("nested/empty")
        .is_dir());
    assert_eq!(
        fs::read_to_string(imported_directory.destination_path.join("nested/plain.txt")).unwrap(),
        "plain fixture\n"
    );
    assert_eq!(
        recover_development_context_publication(&request, "mixed-publication")
            .expect("recover mixed publication"),
        Some(receipt)
    );
}

struct PlainWorkspaceCleanup(PathBuf);
impl Drop for PlainWorkspaceCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
#[test]
fn plain_workspace_rejects_symlinks_and_special_files_without_publishing() {
    let root = test_root("plain-unsafe");
    let _cleanup = PlainWorkspaceCleanup(root.clone());
    let workspace = root.join("office");
    fs::create_dir_all(&workspace).unwrap();
    fs::write(root.join("outside"), "outside fixture").unwrap();
    for (index, link_target) in [root.join("outside"), root.clone()].iter().enumerate() {
        let link = workspace.join("linked");
        std::os::unix::fs::symlink(link_target, &link).unwrap();
        let request = DevelopmentContextExportRequest {
            project_id: "plain".into(),
            repositories: vec![DevelopmentRepositorySelection {
                workspace_id: "office".into(),
                worktree_id: None,
                worktree_path: workspace.clone(),
                role: DevelopmentRepositoryRole::Primary,
            }],
            archive_path: root.join(format!("unsafe-{index}.tar.gz")),
        };
        assert!(export_development_context(request.clone()).is_err());
        assert!(!request.archive_path.exists());
        fs::remove_file(link).unwrap();
    }
    use std::os::unix::ffi::OsStrExt;
    let fifo = std::ffi::CString::new(workspace.join("special").as_os_str().as_bytes()).unwrap();
    // A FIFO exercises special-file rejection without macOS's short socket-path limit.
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    assert!(one_repo_export(&root, &workspace, "special").is_err());
    fs::remove_file(workspace.join("special")).unwrap();
    File::create(workspace.join("oversized"))
        .unwrap()
        .set_len(MAX_OVERLAY_FILE_BYTES + 1)
        .unwrap();
    let oversized_archive = root.join("oversized.tar.gz");
    assert!(one_repo_export(&root, &workspace, "oversized").is_err());
    assert!(!oversized_archive.exists());
}

#[test]
fn plain_workspace_manifest_rejects_git_state_and_unsafe_directories() {
    let root = test_root("plain-manifest");
    let _cleanup = PlainWorkspaceCleanup(root.clone());
    let workspace = root.join("office");
    fs::create_dir_all(&workspace).unwrap();
    fs::write(workspace.join("notes.txt"), "notes").unwrap();
    let exported = one_repo_export(&root, &workspace, "plain-manifest").unwrap();
    let unpacked = root.join("unpacked");
    unpack_archive(&exported.archive_path, &unpacked);
    fs::remove_file(unpacked.join("manifest.json")).unwrap();
    for case in 0..5 {
        let mut manifest = exported.manifest.clone();
        match case {
            0 => manifest.schema_version = 2,
            1 => manifest.repositories[0].head_sha = "a".repeat(40),
            2 => manifest.repositories[0]
                .directories
                .push("../outside".into()),
            3 => manifest.repositories[0].directories.push(".git".into()),
            _ => {
                manifest.repositories[0].overlay[0].index =
                    manifest.repositories[0].overlay[0].worktree.clone()
            }
        }
        let archive = root.join(format!("malformed-{case}.tar.gz"));
        write_archive(
            &archive,
            private_create_new(&archive).unwrap(),
            &unpacked,
            &manifest,
        )
        .unwrap();
        let destination = root.join(format!("managed/case-{case}"));
        assert!(import_development_context(DevelopmentContextImportRequest {
            expected_archive_sha256: sha256_file(&archive).unwrap(),
            archive_path: archive,
            expected_project_id: manifest.project_id,
            expected_source_repositories: None,
            destination_root: destination.clone(),
        })
        .is_err());
        assert!(!destination.exists());
    }
}

#[test]
fn exports_two_repositories_with_unpushed_commits_and_exact_dirty_states() {
    let root = test_root("two-repositories");
    let primary = root.join("chariox");
    let supporting = root.join("chariox-cloud");
    init_repository(&primary, "primary.txt", "base\n");
    init_repository(&supporting, "supporting.txt", "support\n");
    git(
        &primary,
        &[
            "remote",
            "add",
            "origin",
            "https://user:secret@example.com/org/chariox.git",
        ],
    );
    fs::write(primary.join("unpushed.txt"), "unpushed\n").expect("write unpushed file");
    git(&primary, &["add", "unpushed.txt"]);
    git(&primary, &["commit", "-m", "unpushed"]);

    fs::write(primary.join("staged-and-working.txt"), "staged\n").expect("write staged file");
    git(&primary, &["add", "staged-and-working.txt"]);
    fs::write(primary.join("staged-and-working.txt"), "working\n").expect("write working file");
    fs::write(primary.join("untracked.txt"), "untracked\n").expect("write untracked file");
    fs::write(primary.join(".env.local"), "SECRET=not-transferred\n")
        .expect("write excluded environment file");
    fs::create_dir_all(primary.join(".chariox")).expect("create repository capability directory");
    fs::write(
        primary.join(".chariox/project.json"),
        "{\"enabled\":true}\n",
    )
    .expect("write repository capability");
    fs::write(primary.join("AGENTS.md"), "agent instructions\n").expect("write instructions");

    let archive_path = root.join("development-context.tar.gz");
    let result = export_development_context(DevelopmentContextExportRequest {
        project_id: "project-1".to_string(),
        repositories: vec![
            DevelopmentRepositorySelection {
                workspace_id: primary.display().to_string(),
                worktree_id: None,
                worktree_path: primary.clone(),
                role: DevelopmentRepositoryRole::Primary,
            },
            DevelopmentRepositorySelection {
                workspace_id: supporting.display().to_string(),
                worktree_id: None,
                worktree_path: supporting.clone(),
                role: DevelopmentRepositoryRole::Supporting,
            },
        ],
        archive_path: archive_path.clone(),
    })
    .expect("development context should export");

    assert_eq!(result.manifest.repositories.len(), 2);
    assert_eq!(
        result.manifest.repositories[0].role,
        DevelopmentRepositoryRole::Primary
    );
    assert_eq!(
        result.manifest.repositories[1].role,
        DevelopmentRepositoryRole::Supporting
    );
    assert_eq!(
        result.manifest.repositories[0].origin_url.as_deref(),
        Some("https://example.com/org/chariox.git")
    );
    assert_eq!(
        result.source_repositories[0].source_workspace_id,
        primary.display().to_string()
    );
    assert!(!serde_json::to_string(&result.manifest)
        .expect("manifest should serialize")
        .contains(&primary.display().to_string()));
    assert_eq!(
        sha256_file(&archive_path).expect("archive should hash"),
        result.archive_sha256
    );
    let repeated_archive_path = root.join("development-context-repeated.tar.gz");
    let repeated = export_development_context(DevelopmentContextExportRequest {
        project_id: "project-1".to_string(),
        repositories: vec![
            DevelopmentRepositorySelection {
                workspace_id: primary.display().to_string(),
                worktree_id: None,
                worktree_path: primary.clone(),
                role: DevelopmentRepositoryRole::Primary,
            },
            DevelopmentRepositorySelection {
                workspace_id: supporting.display().to_string(),
                worktree_id: None,
                worktree_path: supporting.clone(),
                role: DevelopmentRepositoryRole::Supporting,
            },
        ],
        archive_path: repeated_archive_path.clone(),
    })
    .expect("unchanged development context should export again");
    assert_eq!(repeated.archive_sha256, result.archive_sha256);
    assert_eq!(
        fs::read(repeated_archive_path).expect("read repeated archive"),
        fs::read(&archive_path).expect("read original archive")
    );
    assert_no_export_temporaries(&root);

    let unpacked = root.join("unpacked");
    unpack_archive(&archive_path, &unpacked);
    let primary_manifest = &result.manifest.repositories[0];
    let clone = root.join("bundle-clone");
    git_in(
        &root,
        &[
            "clone",
            unpacked
                .join(&primary_manifest.bundle_path)
                .to_str()
                .expect("bundle path"),
            clone.to_str().expect("clone path"),
        ],
    );
    assert_eq!(
        git_text_test(&clone, &["rev-parse", "HEAD"]),
        primary_manifest.head_sha
    );
    assert_eq!(
        fs::read_to_string(clone.join("unpushed.txt")).expect("unpushed file"),
        "unpushed\n"
    );

    let overlay = primary_manifest
        .overlay
        .iter()
        .map(|entry| (entry.path.as_str(), entry))
        .collect::<BTreeMap<_, _>>();
    assert!(!overlay.contains_key(".env.local"));
    assert!(overlay.contains_key(".chariox/project.json"));
    assert!(overlay.contains_key("AGENTS.md"));
    let staged = overlay
        .get("staged-and-working.txt")
        .expect("staged and working entry");
    assert_file_state_bytes(&unpacked, &staged.index, b"staged\n");
    assert_file_state_bytes(&unpacked, &staged.worktree, b"working\n");
    let untracked = overlay.get("untracked.txt").expect("untracked entry");
    assert_eq!(untracked.index, DevelopmentFileState::Absent);
    assert_file_state_bytes(&unpacked, &untracked.worktree, b"untracked\n");

    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn rejects_duplicate_sources_external_symlinks_submodules_and_lfs() {
    let root = test_root("unsafe-repositories");
    let repository = root.join("repository");
    init_repository(&repository, "tracked.txt", "base\n");

    let duplicate = export_development_context(DevelopmentContextExportRequest {
        project_id: "project-duplicate".to_string(),
        repositories: vec![
            DevelopmentRepositorySelection {
                workspace_id: "one".to_string(),
                worktree_id: None,
                worktree_path: repository.clone(),
                role: DevelopmentRepositoryRole::Primary,
            },
            DevelopmentRepositorySelection {
                workspace_id: "two".to_string(),
                worktree_id: None,
                worktree_path: repository.clone(),
                role: DevelopmentRepositoryRole::Supporting,
            },
        ],
        archive_path: root.join("duplicate.tar.gz"),
    })
    .expect_err("duplicate source should fail");
    assert!(duplicate.to_string().contains("selected more than once"));

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("/tmp/outside", repository.join("outside-link"))
            .expect("create external symlink");
        git(&repository, &["add", "outside-link"]);
        git(&repository, &["commit", "-m", "external symlink"]);
        let error = one_repo_export(&root, &repository, "external-symlink")
            .expect_err("external symlink should fail");
        assert!(error.to_string().contains("points outside the repository"));
        git(&repository, &["reset", "--hard", "HEAD~1"]);
    }

    let head = git_text_test(&repository, &["rev-parse", "HEAD"]);
    let cacheinfo = format!("160000,{head},vendor/dependency");
    git(
        &repository,
        &["update-index", "--add", "--cacheinfo", &cacheinfo],
    );
    git(&repository, &["commit", "-m", "submodule entry"]);
    let submodule =
        one_repo_export(&root, &repository, "submodule").expect_err("submodule should fail");
    assert!(submodule.to_string().contains("contains submodule"));
    git(&repository, &["reset", "--hard", "HEAD~1"]);

    fs::write(
        repository.join("lfs-pointer.bin"),
        "version https://git-lfs.github.com/spec/v1\noid sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\nsize 1\n",
    )
    .expect("write LFS pointer");
    git(&repository, &["add", "lfs-pointer.bin"]);
    git(&repository, &["commit", "-m", "lfs pointer"]);
    let lfs = one_repo_export(&root, &repository, "lfs").expect_err("LFS should fail");
    assert!(lfs.to_string().contains("Git LFS pointers"));

    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn accepts_repositories_that_only_mention_the_lfs_pointer_header() {
    let root = test_root("lfs-header-mention");
    let repository = root.join("repository");
    init_repository(&repository, "tracked.txt", "base\n");
    // Source, docs and a small file that merely quote the header, including
    // one that has it at the start of a line but not at the start of the file.
    fs::write(
        repository.join("detector.rs"),
        "const HEADER: &[u8] = b\"version https://git-lfs.github.com/spec/v1\\n\";\n",
    )
    .expect("write source");
    fs::write(
        repository.join("NOTES.md"),
        "A pointer looks like:\n\nversion https://git-lfs.github.com/spec/v1\noid sha256:aaaa\nsize 1\n",
    )
    .expect("write notes");
    git(&repository, &["add", "."]);
    git(&repository, &["commit", "-m", "mention the header"]);
    one_repo_export(&root, &repository, "mention").expect("a mention is not an LFS pointer");

    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn rejects_dirty_symlinks_and_requires_exactly_one_primary() {
    let root = test_root("selection-and-dirty-symlink");
    let repository = root.join("repository");
    init_repository(&repository, "tracked.txt", "base\n");

    let missing_primary = export_development_context(DevelopmentContextExportRequest {
        project_id: "project-missing-primary".to_string(),
        repositories: vec![DevelopmentRepositorySelection {
            workspace_id: "workspace".to_string(),
            worktree_id: None,
            worktree_path: repository.clone(),
            role: DevelopmentRepositoryRole::Supporting,
        }],
        archive_path: root.join("missing-primary.tar.gz"),
    })
    .expect_err("missing primary should fail");
    assert!(missing_primary.to_string().contains("exactly one primary"));

    let occupied_archive = root.join("occupied.tar.gz");
    fs::write(&occupied_archive, "owned by another export\n").expect("write occupied archive");
    let occupied = export_development_context(DevelopmentContextExportRequest {
        project_id: "project-occupied".to_string(),
        repositories: vec![DevelopmentRepositorySelection {
            workspace_id: "workspace".to_string(),
            worktree_id: None,
            worktree_path: repository.clone(),
            role: DevelopmentRepositoryRole::Primary,
        }],
        archive_path: occupied_archive.clone(),
    })
    .expect_err("occupied archive should fail without replacement");
    assert!(occupied.to_string().contains("already exists"));
    assert_eq!(
        fs::read_to_string(occupied_archive).expect("read occupied archive"),
        "owned by another export\n"
    );

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("tracked.txt", repository.join("dirty-link"))
            .expect("create dirty symlink");
        let dirty = one_repo_export(&root, &repository, "dirty-link")
            .expect_err("dirty symlink should fail");
        assert!(dirty.to_string().contains("must be a regular file"));
        fs::remove_file(repository.join("dirty-link")).expect("remove dirty symlink");
    }

    fs::write(
        repository.join("dirty-lfs.bin"),
        "version https://git-lfs.github.com/spec/v1\noid sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\nsize 1\n",
    )
    .expect("write dirty LFS pointer");
    let dirty_lfs = one_repo_export(&root, &repository, "dirty-lfs")
        .expect_err("dirty LFS pointer should fail");
    assert!(dirty_lfs
        .to_string()
        .contains("dirty overlay contains a Git LFS pointer"));

    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn rejects_in_repository_outputs_shallow_sources_and_oversized_index_blobs() {
    let root = test_root("bounded-sources");
    let repository = root.join("repository");
    init_repository(&repository, "tracked.txt", "base\n");

    let inside = export_development_context(DevelopmentContextExportRequest {
        project_id: "project-inside-output".to_string(),
        repositories: vec![DevelopmentRepositorySelection {
            workspace_id: "workspace".to_string(),
            worktree_id: None,
            worktree_path: repository.clone(),
            role: DevelopmentRepositoryRole::Primary,
        }],
        archive_path: repository.join("generated/context.tar.gz"),
    })
    .expect_err("output inside source should fail");
    assert!(inside.to_string().contains("cannot be created inside"));
    assert!(!repository.join("generated").exists());

    fs::write(repository.join("second.txt"), "second\n").expect("write second commit");
    git(&repository, &["add", "second.txt"]);
    git(&repository, &["commit", "-m", "second"]);
    let shallow = root.join("shallow");
    let source_url = format!("file://{}", repository.display());
    git_in(
        &root,
        &[
            "clone",
            "--depth",
            "1",
            &source_url,
            shallow.to_str().expect("shallow path"),
        ],
    );
    let shallow_error =
        one_repo_export(&root, &shallow, "shallow").expect_err("shallow source should fail");
    // MP-08 / MP-11 BY-03: Copy shows this refusal; it must say how to recover.
    assert!(shallow_error.to_string().contains(
        "is a shallow clone; fetch its full history with `git fetch --unshallow`, then copy again"
    ));

    let oversized = vec![b'x'; MAX_OVERLAY_FILE_BYTES as usize + 1];
    fs::write(repository.join("oversized.bin"), oversized).expect("write oversized file");
    git(&repository, &["add", "oversized.bin"]);
    let oversized_error = one_repo_export(&root, &repository, "oversized-index")
        .expect_err("oversized staged blob should fail before reading it");
    assert!(oversized_error.to_string().contains("maximum is 16777216"));

    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn bounds_bundle_writes_and_handles_unicode_ignore_patterns() {
    let root = test_root("bounded-bundle-and-unicode-ignore");
    let repository = root.join("repository");
    init_repository(&repository, "tracked.txt", "base\n");

    let bounded_bundle = root.join("bounded.bundle");
    let bundle_error = create_git_bundle(&repository, &bounded_bundle, 64)
        .expect_err("small bundle limit should stop the Git writer");
    assert!(bundle_error.to_string().contains("exceeds 64 bytes"));
    assert!(!bounded_bundle.exists());

    fs::write(repository.join(".charioxignore"), "**/*.pem\n")
        .expect("write context ignore patterns");
    let unicode_directory = repository.join("κλειδί");
    fs::create_dir_all(&unicode_directory).expect("create Unicode directory");
    fs::write(unicode_directory.join("秘密.pem"), "not transferred\n")
        .expect("write ignored Unicode path");
    fs::write(unicode_directory.join("included.txt"), "transferred\n")
        .expect("write included Unicode path");

    let exported = one_repo_export(&root, &repository, "unicode-ignore")
        .expect("Unicode ignore matching should not panic");
    let paths = exported.manifest.repositories[0]
        .overlay
        .iter()
        .map(|entry| entry.path.as_str())
        .collect::<BTreeSet<_>>();
    assert!(!paths.contains("κλειδί/秘密.pem"));
    assert!(paths.contains("κλειδί/included.txt"));

    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn preserves_source_repository_basename_as_the_target_directory() {
    let root = test_root("bounded-target-directory");
    let repository = root.join("repository");
    init_repository(&repository, "tracked.txt", "base\n");
    let long_name = "remote-name";
    let origin = format!("https://example.com/org/{long_name}.git");
    git(&repository, &["remote", "add", "origin", &origin]);

    let first = one_repo_export(&root, &repository, "source-basename-first")
        .expect("source basename should be the target");
    assert_eq!(
        first.manifest.repositories[0].target_directory,
        "repository"
    );
    assert_eq!(first.manifest.repositories[0].logical_name, long_name);

    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn ordinary_export_refuses_basename_collisions_without_renaming() {
    for supporting_name in ["Same-Name", "same-name"] {
        for supporting_git in [true, false] {
            let root = test_root("ordinary-basename-collision");
            let _cleanup = PlainWorkspaceCleanup(root.clone());
            let first = root.join("first/Same-Name");
            let second = root.join("second").join(supporting_name);
            init_repository(&first, "first.txt", "first\n");
            if supporting_git {
                init_repository(&second, "second.txt", "second\n");
            } else {
                fs::create_dir_all(&second).unwrap();
                fs::write(second.join("second.txt"), "second\n").unwrap();
            }
            let archive = root.join("collision.tar.gz");
            let error = export_development_context(DevelopmentContextExportRequest {
                project_id: "collision-project".to_string(),
                repositories: vec![
                    DevelopmentRepositorySelection {
                        workspace_id: "first".to_string(),
                        worktree_id: None,
                        worktree_path: first.clone(),
                        role: DevelopmentRepositoryRole::Primary,
                    },
                    DevelopmentRepositorySelection {
                        workspace_id: "second".to_string(),
                        worktree_id: None,
                        worktree_path: second.clone(),
                        role: DevelopmentRepositoryRole::Supporting,
                    },
                ],
                archive_path: archive.clone(),
            })
            .expect_err("Copy must refuse colliding basenames rather than rename");
            assert!(error.to_string().contains("collides with another selected"));
            assert!(!archive.exists());
            assert_no_export_temporaries(&root);
            assert_eq!(
                fs::read_to_string(first.join("first.txt")).unwrap(),
                "first\n"
            );
            assert_eq!(
                fs::read_to_string(second.join("second.txt")).unwrap(),
                "second\n"
            );
        }
    }
}

#[test]
fn managed_destination_names_use_common_component_safety() {
    for name in [
        "state",
        "sessions",
        "provider-home",
        "managed-context",
        ".provider-account",
        ".chariox",
        ".chariox-empty-context-context-id",
    ] {
        export::validate_repository_basename(name).expect("safe component is exportable");
    }
    for name in [
        "",
        ".",
        "..",
        "../state",
        "/state",
        "state/sessions",
        "bad\nname",
    ] {
        assert!(export::validate_repository_basename(name).is_err());
    }
    let mut occupied = BTreeSet::new();
    export::target_directory_for_export("same-name", &mut occupied).unwrap();
    assert!(export::target_directory_for_export("SAME-NAME", &mut occupied).is_err());
}

#[test]
fn managed_generic_names_publish_replay_and_cleanup_at_actual_destination() {
    let _lock = crate::env_lock::lock();
    let root = test_root("generic-publication-names");
    let _cleanup = PlainWorkspaceCleanup(root.clone());
    for placement in ["home-layout", "custom-root"] {
        let repository_root = root.join(placement).join("repositories");
        let control_state = if placement == "home-layout" {
            repository_root.join(".chariox")
        } else {
            root.join(placement).join("control-state")
        };
        let control_parent = control_state.join("managed-context-workspaces");
        fs::create_dir_all(&control_parent).unwrap();
        fs::create_dir_all(&repository_root).unwrap();
        let _environment = ManagedPublicationEnvGuard::set(&control_state, &repository_root);
        let _state_home =
            TestEnvironmentVariableGuard::set("CHARIOX_HOME", Some(control_state.as_os_str()));
        for name in [
            "state",
            "sessions",
            "provider-home",
            ".chariox-empty-context-id",
        ] {
            let source = root.join("source").join(name);
            if !source.exists() {
                init_repository(&source, "tracked.txt", "retained user content\n");
            }
            let project = format!("{placement}-{name}");
            let exported = one_repo_export(&root, &source, &project).unwrap();
            assert_eq!(exported.manifest.repositories[0].target_directory, name);
            let publication = format!("publication-{}", name.trim_start_matches('.'));
            let request = DevelopmentContextImportRequest {
                archive_path: exported.archive_path,
                expected_archive_sha256: exported.archive_sha256,
                expected_project_id: format!("project-{project}"),
                expected_source_repositories: None,
                destination_root: control_parent.join(&publication),
            };
            let imported =
                import_development_context_with_publication(request.clone(), publication.clone())
                    .expect("generic basename publishes at actual destination");
            assert_eq!(
                imported.repositories[0].destination_path,
                repository_root.join(name)
            );
            let replay = recover_development_context_publication(&request, &publication)
                .expect("recover generic-name publication")
                .expect("publication receipt exists");
            assert_eq!(
                replay.repositories[0].destination_path,
                imported.repositories[0].destination_path
            );
        }
    }
}

#[test]
fn managed_chariox_basename_checks_actual_control_destination() {
    let _lock = crate::env_lock::lock();
    let root = test_root("chariox-control-collision");
    let _cleanup = PlainWorkspaceCleanup(root.clone());
    let home = root.join("home");
    let state = home.join(".chariox");
    let control = state.join("managed-context-workspaces");
    fs::create_dir_all(&control).unwrap();
    fs::write(state.join("marker"), "preserve control state").unwrap();
    let _environment = ManagedPublicationEnvGuard::set(&state, &home);
    let _state_home = TestEnvironmentVariableGuard::set("CHARIOX_HOME", Some(state.as_os_str()));
    let source = root.join("source/.chariox");
    init_repository(&source, "tracked.txt", "user repository\n");
    let exported = one_repo_export(&root, &source, "chariox-control-collision").unwrap();
    assert_eq!(
        exported.manifest.repositories[0].target_directory,
        ".chariox"
    );
    let error = import_development_context_with_publication(
        DevelopmentContextImportRequest {
            archive_path: exported.archive_path,
            expected_archive_sha256: exported.archive_sha256,
            expected_project_id: "project-chariox-control-collision".to_string(),
            expected_source_repositories: None,
            destination_root: control.join("publication"),
        },
        "publication".to_string(),
    )
    .expect_err("actual control destination is protected");
    assert!(error
        .to_string()
        .contains("protected Chariox service state"));
    assert_eq!(
        fs::read_to_string(state.join("marker")).unwrap(),
        "preserve control state"
    );
    assert!(!control.join("publication").exists());
}

#[test]
fn managed_export_rejects_case_insensitive_source_basename_collisions() {
    crate::test_support::isolated_env_test!();
    let _lock = crate::env_lock::lock();
    let root = test_root("managed-export-name-collision");
    let control_state = root.join("control-state");
    let repository_root = root.join("repository-root");
    fs::create_dir_all(&control_state).expect("create control state");
    fs::create_dir_all(&repository_root).expect("create repository root");
    let _environment = ManagedPublicationEnvGuard::set(&control_state, &repository_root);

    let first = root.join("first").join("Same-Name");
    let second = root.join("second").join("same-name");
    init_repository(&first, "first.txt", "first\n");
    init_repository(&second, "second.txt", "second\n");
    let archive = control_state.join("collision.tar.gz");
    let error = export_development_context(DevelopmentContextExportRequest {
        project_id: "managed-collision-project".to_string(),
        repositories: vec![
            DevelopmentRepositorySelection {
                workspace_id: "first".to_string(),
                worktree_id: None,
                worktree_path: first,
                role: DevelopmentRepositoryRole::Primary,
            },
            DevelopmentRepositorySelection {
                workspace_id: "second".to_string(),
                worktree_id: None,
                worktree_path: second,
                role: DevelopmentRepositoryRole::Supporting,
            },
        ],
        archive_path: archive.clone(),
    })
    .expect_err("managed copies must fail on case-insensitive basename collision");

    assert!(error.to_string().contains("collides with another selected"));
    assert!(!archive.exists());
    assert_no_export_temporaries(&control_state);
    drop(_environment);
    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn managed_publication_preserves_basename_under_trusted_root_and_recovers_retry() {
    crate::test_support::isolated_env_test!();
    let _lock = crate::env_lock::lock();
    let root = test_root("managed-publication-selected-root");
    let control_state = root.join("control-state");
    let control_parent = control_state.join("managed-context-workspaces");
    let repository_root = root.join("selected repository root");
    fs::create_dir_all(&control_parent).expect("create private control parent");
    fs::create_dir_all(&repository_root).expect("create selected repository root");
    let _environment = ManagedPublicationEnvGuard::set(&control_state, &repository_root);

    let source = root.join("source-project-name");
    init_repository(&source, "tracked.txt", "copied repository\n");
    let archive_path = control_state.join("development.tar.gz");
    let exported = export_development_context(DevelopmentContextExportRequest {
        project_id: "selected-root-project".to_string(),
        repositories: vec![DevelopmentRepositorySelection {
            workspace_id: "source-workspace".to_string(),
            worktree_id: None,
            worktree_path: source.clone(),
            role: DevelopmentRepositoryRole::Primary,
        }],
        archive_path,
    })
    .expect("export managed publication");
    assert_eq!(
        exported.manifest.repositories[0].target_directory,
        "source-project-name"
    );

    let request = DevelopmentContextImportRequest {
        archive_path: exported.archive_path,
        expected_archive_sha256: exported.archive_sha256,
        expected_project_id: "selected-root-project".to_string(),
        expected_source_repositories: None,
        destination_root: control_parent.join("transfer-1"),
    };
    let receipt =
        import_development_context_with_publication(request.clone(), "transfer-1".to_string())
            .expect("publish under the bootstrap-selected repository root");
    let copied_repository = repository_root.join("source-project-name");
    assert_eq!(
        receipt.repositories[0].target_directory,
        "source-project-name"
    );
    assert_eq!(receipt.repositories[0].destination_path, copied_repository);
    assert_eq!(
        fs::read_to_string(copied_repository.join("tracked.txt")).expect("read copied repository"),
        "copied repository\n"
    );
    assert_eq!(
        recover_development_context_publication(&request, "transfer-1")
            .expect("recover completed transfer")
            .expect("existing transfer is recoverable"),
        receipt,
        "retry recovery must return the same publication instead of copying again"
    );

    drop(_environment);
    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn managed_publication_rejects_existing_and_symlink_repository_targets() {
    crate::test_support::isolated_env_test!();
    let _lock = crate::env_lock::lock();
    let root = test_root("managed-publication-target-collision");
    let control_state = root.join("control-state");
    let control_parent = control_state.join("managed-context-workspaces");
    let repository_root = root.join("selected-root");
    fs::create_dir_all(&control_parent).expect("create private control parent");
    fs::create_dir_all(&repository_root).expect("create selected repository root");
    let _environment = ManagedPublicationEnvGuard::set(&control_state, &repository_root);

    let source = root.join("same-basename");
    init_repository(&source, "tracked.txt", "source\n");
    let exported =
        one_repo_export(&root, &source, "target-collision").expect("export collision fixture");
    let occupied = repository_root.join("same-basename");
    fs::create_dir_all(&occupied).expect("create existing repository target");
    fs::write(occupied.join("owner.txt"), "keep existing data\n")
        .expect("write existing target marker");

    let error = import_development_context_with_publication(
        DevelopmentContextImportRequest {
            archive_path: exported.archive_path.clone(),
            expected_archive_sha256: exported.archive_sha256.clone(),
            expected_project_id: exported.manifest.project_id.clone(),
            expected_source_repositories: None,
            destination_root: control_parent.join("directory-collision"),
        },
        "directory-collision".to_string(),
    )
    .expect_err("existing repository target must not be replaced");
    assert!(error.to_string().contains("already exists"));
    assert_eq!(
        fs::read_to_string(occupied.join("owner.txt")).expect("read existing target marker"),
        "keep existing data\n"
    );
    assert!(!control_parent.join("directory-collision").exists());

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        fs::remove_dir_all(&occupied).expect("remove existing target fixture");
        let outside = root.join("outside");
        fs::create_dir_all(&outside).expect("create symlink target");
        fs::write(outside.join("owner.txt"), "keep symlink target data\n")
            .expect("write symlink target marker");
        symlink(&outside, &occupied).expect("create colliding repository symlink");
        let error = import_development_context_with_publication(
            DevelopmentContextImportRequest {
                archive_path: exported.archive_path,
                expected_archive_sha256: exported.archive_sha256,
                expected_project_id: exported.manifest.project_id,
                expected_source_repositories: None,
                destination_root: control_parent.join("symlink-collision"),
            },
            "symlink-collision".to_string(),
        )
        .expect_err("symlink repository target must be rejected");
        assert!(error.to_string().contains("already exists"));
        assert_eq!(
            fs::read_to_string(outside.join("owner.txt")).expect("read symlink target marker"),
            "keep symlink target data\n"
        );
        assert!(!control_parent.join("symlink-collision").exists());
    }

    drop(_environment);
    fs::remove_dir_all(root).expect("remove test root");
}

#[cfg(unix)]
#[test]
fn managed_publication_rejects_symlinked_and_traversing_repository_roots() {
    crate::test_support::isolated_env_test!();
    use std::os::unix::fs::symlink;

    let _lock = crate::env_lock::lock();
    let root = test_root("managed-publication-unsafe-root");
    let control_state = root.join("control-state");
    let control_parent = control_state.join("managed-context-workspaces");
    let repository_root = root.join("selected-root");
    fs::create_dir_all(&control_parent).expect("create private control parent");
    fs::create_dir_all(&repository_root).expect("create selected repository root");
    let _environment = ManagedPublicationEnvGuard::set(&control_state, &repository_root);

    let source = root.join("unsafe-root-repository");
    init_repository(&source, "tracked.txt", "source\n");
    let exported =
        one_repo_export(&root, &source, "unsafe-managed-root").expect("export unsafe-root fixture");

    let repository_root_link = root.join("selected-root-link");
    symlink(&repository_root, &repository_root_link).expect("create root symlink");
    std::env::set_var(
        crate::managed_bootstrap::MANAGED_REPOSITORY_ROOT_ENV,
        &repository_root_link,
    );
    let symlink_error = import_development_context_with_publication(
        DevelopmentContextImportRequest {
            archive_path: exported.archive_path.clone(),
            expected_archive_sha256: exported.archive_sha256.clone(),
            expected_project_id: exported.manifest.project_id.clone(),
            expected_source_repositories: None,
            destination_root: control_parent.join("symlink-root"),
        },
        "symlink-root".to_string(),
    )
    .expect_err("a symlink repository root must be rejected");
    assert!(symlink_error
        .to_string()
        .contains("must be a real directory"));
    assert!(!control_parent.join("symlink-root").exists());
    assert!(!repository_root.join("unsafe-root-repository").exists());

    let traversing_root = repository_root.join("..").join("selected-root");
    std::env::set_var(
        crate::managed_bootstrap::MANAGED_REPOSITORY_ROOT_ENV,
        &traversing_root,
    );
    let traversal_error = import_development_context_with_publication(
        DevelopmentContextImportRequest {
            archive_path: exported.archive_path,
            expected_archive_sha256: exported.archive_sha256,
            expected_project_id: exported.manifest.project_id,
            expected_source_repositories: None,
            destination_root: control_parent.join("traversing-root"),
        },
        "traversing-root".to_string(),
    )
    .expect_err("a parent-directory root component must be rejected");
    assert!(traversal_error
        .to_string()
        .contains("managed repository root"));
    assert!(!control_parent.join("traversing-root").exists());
    assert!(!repository_root.join("unsafe-root-repository").exists());

    drop(_environment);
    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn managed_repository_root_defaults_to_home_chariox_without_bootstrap_selection() {
    crate::test_support::isolated_env_test!();
    let _lock = crate::env_lock::lock();
    let _repository_root = TestEnvironmentVariableGuard::set(
        crate::managed_bootstrap::MANAGED_REPOSITORY_ROOT_ENV,
        None,
    );
    assert_eq!(
        crate::managed_bootstrap::managed_repository_root_from_env()
            .expect("default managed repository root"),
        PathBuf::from("/home/chariox")
    );
}

#[test]
fn fails_closed_on_invalid_ignore_files_and_bounded_path_enumeration() {
    let root = test_root("bounded-enumeration-and-ignore");
    let repository = root.join("repository");
    init_repository(&repository, "tracked.txt", "base\n");

    fs::write(repository.join(".charioxignore"), [0xff, 0xfe]).expect("write invalid ignore file");
    let invalid = one_repo_export(&root, &repository, "invalid-ignore")
        .expect_err("invalid UTF-8 ignore file should fail closed");
    assert!(invalid.to_string().contains("valid UTF-8"));
    assert!(!root.join("invalid-ignore.tar.gz").exists());
    assert_no_export_temporaries(&root);

    fs::write(
        repository.join(".charioxignore"),
        vec![b'a'; MAX_CONTEXT_IGNORE_BYTES as usize + 1],
    )
    .expect("write oversized ignore file");
    let oversized = one_repo_export(&root, &repository, "oversized-ignore")
        .expect_err("oversized ignore file should fail before reading it");
    assert!(oversized.to_string().contains("maximum is 262144"));
    assert!(!root.join("oversized-ignore.tar.gz").exists());
    assert_no_export_temporaries(&root);

    fs::remove_file(repository.join(".charioxignore")).expect("remove ignore file");
    fs::write(repository.join("one.txt"), "one\n").expect("write first untracked file");
    fs::write(repository.join("two.txt"), "two\n").expect("write second untracked file");
    let mut enumerated = 0;
    stream_git_nul_records(
        &repository,
        &["ls-files", "--others", "--exclude-standard", "-z", "--"],
        1, // The legacy count argument no longer limits Copy.
        |_| {
            enumerated += 1;
            Ok(())
        },
    )
    .expect("ordinary files are admitted by byte/time budgets, not counts");
    assert_eq!(enumerated, 2);

    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn publishes_archives_without_clobbering_an_existing_destination() {
    let root = test_root("atomic-archive-publication");
    let temporary = root.join("temporary.tar.gz");
    let destination = root.join("destination.tar.gz");
    fs::write(&temporary, "complete archive\n").expect("write temporary archive");
    fs::write(&destination, "existing archive\n").expect("write existing archive");

    let error = publish_archive_no_clobber(&temporary, &destination, &root)
        .expect_err("publication must not replace an occupied destination");
    assert!(error.to_string().contains("already exists"));
    assert_eq!(
        fs::read_to_string(destination).expect("read existing archive"),
        "existing archive\n"
    );

    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn bounds_manifest_metadata_and_git_text_before_retaining_them() {
    let mut budget = ManifestMemoryBudget::new();
    budget
        .consume(MAX_MANIFEST_BYTES)
        .expect("exact manifest budget should fit");
    let budget_error = budget.consume(1).expect_err("manifest budget must be hard");
    assert!(budget_error
        .to_string()
        .contains("manifest metadata exceeds"));

    let root = test_root("bounded-git-text");
    let repository = root.join("repository");
    init_repository(&repository, "tracked.txt", "base\n");
    let oversized_origin = format!("https://example.com/{}.git", "a".repeat(MAX_GIT_TEXT_BYTES));
    git(&repository, &["remote", "add", "origin", &oversized_origin]);
    let error = one_repo_export(&root, &repository, "oversized-origin")
        .expect_err("oversized Git metadata should fail before retention");
    assert!(error
        .to_string()
        .contains("Git command output exceeds 65536 bytes"));
    assert_no_export_temporaries(&root);

    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn concurrent_exports_reserve_distinct_staging_and_archive_paths() {
    let root = test_root("concurrent-exports");
    let repository = root.join("repository");
    init_repository(&repository, "tracked.txt", "base\n");
    let first_root = root.clone();
    let first_repository = repository.clone();
    let first = std::thread::spawn(move || {
        one_repo_export(&first_root, &first_repository, "concurrent-first")
    });
    let second_root = root.clone();
    let second_repository = repository.clone();
    let second = std::thread::spawn(move || {
        one_repo_export(&second_root, &second_repository, "concurrent-second")
    });

    first
        .join()
        .expect("first export thread should not panic")
        .expect("first concurrent export should succeed");
    second
        .join()
        .expect("second export thread should not panic")
        .expect("second concurrent export should succeed");
    assert_no_export_temporaries(&root);

    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn imports_two_repositories_with_exact_index_and_worktree_states() {
    let root = test_root("import-two-repositories");
    let primary = root.join("source-primary");
    let supporting = root.join("source-supporting");
    init_repository(&primary, "modified.txt", "base\n");
    fs::write(primary.join("deleted.txt"), "delete me\n").expect("write deleted fixture");
    git(&primary, &["add", "deleted.txt"]);
    git(&primary, &["commit", "-m", "add deleted fixture"]);
    init_repository(&supporting, "supporting.txt", "support\n");
    git(
        &primary,
        &[
            "remote",
            "add",
            "origin",
            "https://user:secret@example.com/org/primary.git",
        ],
    );
    git(
        &primary,
        &["update-ref", "refs/remotes/origin/main", "HEAD"],
    );
    git(
        &primary,
        &["branch", "--set-upstream-to", "origin/main", "main"],
    );
    fs::write(primary.join("modified.txt"), "staged\n").expect("write staged state");
    git(&primary, &["add", "modified.txt"]);
    fs::write(primary.join("modified.txt"), "working\n").expect("write working state");
    fs::remove_file(primary.join("deleted.txt")).expect("remove tracked fixture");
    git(&primary, &["add", "deleted.txt"]);
    fs::write(primary.join("untracked.txt"), "untracked\n").expect("write untracked state");

    let archive_path = root.join("context.tar.gz");
    let exported = export_development_context(DevelopmentContextExportRequest {
        project_id: "project-import".to_string(),
        repositories: vec![
            DevelopmentRepositorySelection {
                workspace_id: "primary-workspace".to_string(),
                worktree_id: None,
                worktree_path: primary,
                role: DevelopmentRepositoryRole::Primary,
            },
            DevelopmentRepositorySelection {
                workspace_id: "supporting-workspace".to_string(),
                worktree_id: None,
                worktree_path: supporting,
                role: DevelopmentRepositoryRole::Supporting,
            },
        ],
        archive_path: archive_path.clone(),
    })
    .expect("export import fixture");
    let destination = root.join("managed/project-import");
    let imported = import_development_context(DevelopmentContextImportRequest {
        archive_path,
        expected_archive_sha256: exported.archive_sha256,
        expected_project_id: "project-import".to_string(),
        expected_source_repositories: None,
        destination_root: destination.clone(),
    })
    .expect("import development context");

    assert_eq!(
        imported.destination_root,
        fs::canonicalize(destination.parent().expect("destination parent"))
            .expect("canonical destination parent")
            .join("project-import")
    );
    assert_eq!(imported.repositories.len(), 2);
    let primary_import = imported
        .repositories
        .iter()
        .find(|repository| repository.role == DevelopmentRepositoryRole::Primary)
        .expect("primary import mapping");
    assert_eq!(primary_import.repository_id, imported.primary_repository_id);
    assert!(imported
        .repositories
        .iter()
        .any(|repository| repository.role == DevelopmentRepositoryRole::Supporting));
    assert_eq!(
        fs::read_to_string(primary_import.destination_path.join("modified.txt"))
            .expect("read imported working state"),
        "working\n"
    );
    assert_eq!(
        git_text_test(&primary_import.destination_path, &["show", ":modified.txt"]),
        "staged"
    );
    assert_eq!(
        fs::read_to_string(primary_import.destination_path.join("untracked.txt"))
            .expect("read imported untracked file"),
        "untracked\n"
    );
    assert!(!primary_import.destination_path.join("deleted.txt").exists());
    assert_eq!(
        git_text_test(
            &primary_import.destination_path,
            &["remote", "get-url", "origin"]
        ),
        "https://example.com/org/primary.git"
    );
    assert_eq!(
        git_text_test(
            &primary_import.destination_path,
            &["config", "--local", "--get", "branch.main.remote"]
        ),
        "origin"
    );
    assert_eq!(
        git_text_test(
            &primary_import.destination_path,
            &["config", "--local", "--get", "branch.main.merge"]
        ),
        "refs/heads/main"
    );
    assert!(!git_status_test(
        &primary_import.destination_path,
        &[
            "show-ref",
            "--verify",
            "--quiet",
            "refs/remotes/origin/main"
        ]
    ));
    assert_eq!(
        git_text_test(&primary_import.destination_path, &["rev-parse", "HEAD"]),
        primary_import.head_sha
    );
    assert_no_import_temporaries(&root.join("managed"));

    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn import_rejects_wrong_bindings_corruption_and_occupied_destinations_atomically() {
    let root = test_root("import-rejections");
    let repository = root.join("repository");
    init_repository(&repository, "tracked.txt", "base\n");
    fs::write(repository.join("dirty.txt"), "dirty\n").expect("write dirty file");
    let exported = one_repo_export(&root, &repository, "import-source")
        .expect("export import rejection fixture");

    let wrong_project_destination = root.join("managed/wrong-project");
    let wrong_project = import_development_context(DevelopmentContextImportRequest {
        archive_path: exported.archive_path.clone(),
        expected_archive_sha256: exported.archive_sha256.clone(),
        expected_project_id: "different-project".to_string(),
        expected_source_repositories: None,
        destination_root: wrong_project_destination.clone(),
    })
    .expect_err("wrong project binding should fail");
    assert!(wrong_project
        .to_string()
        .contains("project id does not match"));
    assert!(!wrong_project_destination.exists());

    let corrupt_archive = root.join("corrupt.tar.gz");
    let mut corrupt_bytes = fs::read(&exported.archive_path).expect("read source archive");
    let middle = corrupt_bytes.len() / 2;
    corrupt_bytes[middle] ^= 0xff;
    fs::write(&corrupt_archive, corrupt_bytes).expect("write corrupt archive");
    let corrupt_destination = root.join("managed/corrupt");
    let corrupt = import_development_context(DevelopmentContextImportRequest {
        archive_path: corrupt_archive.clone(),
        expected_archive_sha256: sha256_file(&corrupt_archive).expect("hash corrupt archive"),
        expected_project_id: exported.manifest.project_id.clone(),
        expected_source_repositories: None,
        destination_root: corrupt_destination.clone(),
    })
    .expect_err("corrupt archive should fail before publication");
    match &corrupt {
        DaemonError::ManagedContext {
            code,
            operation,
            retryable,
            ..
        } => assert!(
            (*code == "invalid_managed_context"
                && *operation == "managed development context"
                && !retryable)
                || (*code == "managed_context_unavailable"
                    && (operation.starts_with("read development context")
                        || *operation == "finish development context archive")
                    && *retryable),
            "unexpected corruption error: {corrupt}"
        ),
        _ => panic!("unexpected corruption error: {corrupt}"),
    }
    assert!(!corrupt_destination.exists());

    let occupied = root.join("managed/occupied");
    fs::create_dir_all(&occupied).expect("create occupied destination");
    fs::write(occupied.join("owner.txt"), "not the importer\n").expect("write occupied marker");
    let occupied_error = import_development_context(DevelopmentContextImportRequest {
        archive_path: exported.archive_path,
        expected_archive_sha256: exported.archive_sha256,
        expected_project_id: exported.manifest.project_id,
        expected_source_repositories: None,
        destination_root: occupied.clone(),
    })
    .expect_err("occupied destination should not be replaced");
    assert!(occupied_error.to_string().contains("already exists"));
    assert_eq!(
        fs::read_to_string(occupied.join("owner.txt")).expect("read occupied marker"),
        "not the importer\n"
    );
    assert_no_import_temporaries(&root.join("managed"));

    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn supporting_repository_failure_publishes_no_partial_project() {
    let root = test_root("import-supporting-failure");
    let primary = root.join("primary");
    let supporting = root.join("supporting");
    init_repository(&primary, "primary.txt", "primary\n");
    init_repository(&supporting, "supporting.txt", "supporting\n");
    let source_archive = root.join("source.tar.gz");
    let exported = export_development_context(DevelopmentContextExportRequest {
        project_id: "project-supporting-failure".to_string(),
        repositories: vec![
            DevelopmentRepositorySelection {
                workspace_id: "primary".to_string(),
                worktree_id: None,
                worktree_path: primary,
                role: DevelopmentRepositoryRole::Primary,
            },
            DevelopmentRepositorySelection {
                workspace_id: "supporting".to_string(),
                worktree_id: None,
                worktree_path: supporting,
                role: DevelopmentRepositoryRole::Supporting,
            },
        ],
        archive_path: source_archive,
    })
    .expect("export two-repository fixture");
    let unpacked = root.join("unpacked-corrupt-supporting");
    unpack_archive(&exported.archive_path, &unpacked);
    fs::remove_file(unpacked.join("manifest.json")).expect("remove extracted manifest");
    let mut broken_manifest = exported.manifest;
    let supporting_manifest = broken_manifest
        .repositories
        .iter_mut()
        .find(|repository| repository.role == DevelopmentRepositoryRole::Supporting)
        .expect("supporting manifest");
    let supporting_bundle = unpacked.join(&supporting_manifest.bundle_path);
    fs::write(&supporting_bundle, "not a Git bundle\n").expect("corrupt supporting bundle");
    supporting_manifest.bundle_size_bytes = fs::metadata(&supporting_bundle)
        .expect("supporting bundle metadata")
        .len();
    supporting_manifest.bundle_sha256 =
        sha256_file(&supporting_bundle).expect("hash corrupt supporting bundle");
    let broken_archive = root.join("broken-supporting.tar.gz");
    let broken_file = private_create_new(&broken_archive).expect("reserve broken archive");
    write_archive(&broken_archive, broken_file, &unpacked, &broken_manifest)
        .expect("package internally consistent broken archive");

    let destination = root.join("managed/broken-supporting");
    let error = import_development_context(DevelopmentContextImportRequest {
        archive_path: broken_archive.clone(),
        expected_archive_sha256: sha256_file(&broken_archive).expect("hash broken archive"),
        expected_project_id: broken_manifest.project_id,
        expected_source_repositories: None,
        destination_root: destination.clone(),
    })
    .expect_err("invalid supporting bundle should abort the whole import");
    assert!(
        error.to_string().contains("bundle") || error.to_string().contains("clone"),
        "unexpected import error: {error}"
    );
    assert!(!destination.exists());
    assert_no_import_temporaries(&root.join("managed"));

    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn import_rejects_unsafe_manifest_paths_and_archive_symlinks() {
    crate::test_support::isolated_env_test!();
    let _lock = crate::env_lock::lock();
    let root = test_root("import-unsafe-manifest");
    let control_state = root.join("control-state");
    let control_parent = control_state.join("managed-context-workspaces");
    let repository_root = root.join("repository-root");
    fs::create_dir_all(&control_parent).expect("create private control parent");
    fs::create_dir_all(&repository_root).expect("create managed repository root");
    let _environment = ManagedPublicationEnvGuard::set(&control_state, &repository_root);
    let repository = root.join("repository");
    init_repository(&repository, "tracked.txt", "base\n");
    let exported = one_repo_export(&root, &repository, "unsafe-import-source")
        .expect("export unsafe import fixture");
    let unpacked = root.join("unpacked-unsafe-manifest");
    unpack_archive(&exported.archive_path, &unpacked);
    fs::remove_file(unpacked.join("manifest.json")).expect("remove extracted manifest");
    let mut unsafe_manifest = exported.manifest.clone();
    unsafe_manifest.repositories[0].target_directory = "../escape".to_string();
    let unsafe_archive = root.join("unsafe-manifest.tar.gz");
    let unsafe_file = private_create_new(&unsafe_archive).expect("reserve unsafe archive");
    write_archive(&unsafe_archive, unsafe_file, &unpacked, &unsafe_manifest)
        .expect("package unsafe manifest fixture");
    let unsafe_destination = root.join("managed/unsafe-manifest");
    let unsafe_error = import_development_context(DevelopmentContextImportRequest {
        archive_path: unsafe_archive.clone(),
        expected_archive_sha256: sha256_file(&unsafe_archive).expect("hash unsafe archive"),
        expected_project_id: unsafe_manifest.project_id.clone(),
        expected_source_repositories: None,
        destination_root: unsafe_destination.clone(),
    })
    .expect_err("unsafe target directory should fail before extraction");
    assert!(unsafe_error
        .to_string()
        .contains("target directory is unsafe or invalid"));
    assert!(!unsafe_destination.exists());

    let managed_unsafe_destination = control_parent.join("unsafe-manifest");
    let managed_unsafe_error = import_development_context_with_publication(
        DevelopmentContextImportRequest {
            archive_path: unsafe_archive.clone(),
            expected_archive_sha256: sha256_file(&unsafe_archive).expect("hash unsafe archive"),
            expected_project_id: unsafe_manifest.project_id.clone(),
            expected_source_repositories: None,
            destination_root: managed_unsafe_destination.clone(),
        },
        "unsafe-manifest".to_string(),
    )
    .expect_err("managed import must reject a parent-directory target");
    assert!(managed_unsafe_error
        .to_string()
        .contains("target directory is unsafe or invalid"));
    assert!(!managed_unsafe_destination.exists());
    assert!(!root.join("escape").exists());
    assert_no_import_temporaries(&control_parent);

    #[cfg(unix)]
    {
        let archive_symlink = root.join("archive-symlink.tar.gz");
        std::os::unix::fs::symlink(&exported.archive_path, &archive_symlink)
            .expect("create archive symlink");
        let symlink_destination = root.join("managed/archive-symlink");
        let symlink_error = import_development_context(DevelopmentContextImportRequest {
            archive_path: archive_symlink,
            expected_archive_sha256: exported.archive_sha256,
            expected_project_id: exported.manifest.project_id,
            expected_source_repositories: None,
            destination_root: symlink_destination.clone(),
        })
        .expect_err("archive symlink should fail closed");
        assert!(symlink_error.to_string().contains("cannot be a symlink"));
        assert!(!symlink_destination.exists());
    }
    assert_no_import_temporaries(&root.join("managed"));

    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn import_rejects_git_administrative_overlay_paths() {
    let root = test_root("import-git-admin-overlay");
    let repository = root.join("repository");
    init_repository(&repository, "tracked.txt", "base\n");
    fs::write(repository.join("dirty.txt"), "malicious\n").expect("write dirty fixture");
    let exported =
        one_repo_export(&root, &repository, "git-admin-overlay").expect("export overlay fixture");
    let unpacked = root.join("unpacked");
    unpack_archive(&exported.archive_path, &unpacked);
    fs::remove_file(unpacked.join("manifest.json")).expect("remove extracted manifest");
    for (index, alias) in [
        ".GIT/config",
        ".git./config",
        "git~1/config",
        ".\u{200c}git/config",
        "git~1:$INDEX_ALLOCATION/config",
    ]
    .into_iter()
    .enumerate()
    {
        let mut manifest = exported.manifest.clone();
        manifest.repositories[0].overlay[0].path = alias.to_string();
        let archive = root.join(format!("malicious-git-admin-overlay-{index}.tar.gz"));
        let file = private_create_new(&archive).expect("reserve malicious archive");
        write_archive(&archive, file, &unpacked, &manifest).expect("package malicious archive");
        let destination = root.join(format!("managed/git-admin-overlay-{index}"));
        let error = import_development_context(DevelopmentContextImportRequest {
            archive_path: archive.clone(),
            expected_archive_sha256: sha256_file(&archive).expect("hash malicious archive"),
            expected_project_id: manifest.project_id,
            expected_source_repositories: None,
            destination_root: destination.clone(),
        })
        .expect_err("Git administrative overlay must fail closed");
        assert!(
            error.to_string().contains("unsafe repository path"),
            "unexpected alias rejection for {alias}: {error}"
        );
        assert!(!destination.exists());
    }
    assert_no_import_temporaries(&root.join("managed"));
    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn export_refuses_nonportable_git_aliases_and_expanding_attributes() {
    {
        // Export fails on nonportable git admin aliases.
        let root = test_root("export-git-admin-alias");
        let repository = root.join("repository");
        init_repository(&repository, "tracked.txt", "base\n");
        fs::create_dir(repository.join("git~1")).expect("create NTFS alias fixture");
        fs::write(repository.join("git~1/config"), "must not be omitted\n")
            .expect("write NTFS alias fixture");
        let error = one_repo_export(&root, &repository, "git-admin-alias")
            .expect_err("nonportable dirty Git alias must fail export");
        assert!(error.to_string().contains("unsafe repository path"));
        fs::remove_dir_all(root).expect("remove test root");
    }
    {
        // Export rejects checkout expanding attributes.
        let root = test_root("checkout-attributes");
        let repository = root.join("repository");
        init_repository(&repository, "tracked.txt", "$Id$\n");
        fs::write(
            repository.join(".gitattributes"),
            "tracked.txt ident working-tree-encoding=UTF-32\n",
        )
        .expect("write transforming attributes");
        git(&repository, &["add", ".gitattributes"]);
        git(&repository, &["commit", "-m", "add checkout transforms"]);
        let error = one_repo_export(&root, &repository, "checkout-attributes")
            .expect_err("checkout transforms must fail export");
        assert!(error
            .to_string()
            .contains("checkout-transforming attribute"));
        fs::remove_dir_all(root).expect("remove test root");
    }
}

#[test]
fn archive_snapshot_is_immutable_after_source_changes() {
    let root = test_root("archive-snapshot");
    let repository = root.join("repository");
    init_repository(&repository, "tracked.txt", "base\n");
    let exported =
        one_repo_export(&root, &repository, "snapshot-source").expect("export snapshot fixture");
    let original = fs::read(&exported.archive_path).expect("read source archive");
    let snapshot_path = root.join("private-snapshot.tar.gz");
    let (snapshot, size, digest) =
        super::import::snapshot_and_hash_archive(&exported.archive_path, &snapshot_path)
            .expect("snapshot archive");
    fs::write(&exported.archive_path, vec![0_u8; original.len()])
        .expect("mutate source archive in place");
    assert_eq!(size, original.len() as u64);
    assert_eq!(digest, sha256_bytes(&original));
    assert_eq!(fs::read(&snapshot_path).expect("read snapshot"), original);
    let artifacts = root.join("artifacts");
    create_private_directory(&artifacts).expect("create artifacts root");
    let manifest =
        extract_and_verify_archive(snapshot, &exported.manifest.project_id, None, &artifacts)
            .expect("parse immutable snapshot");
    assert_eq!(manifest, exported.manifest);
    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn import_rejects_pax_extension_bomb_before_body_allocation() {
    let root = test_root("pax-bomb");
    let archive = root.join("pax-bomb.tar.gz");
    let file = private_create_new(&archive).expect("reserve PAX archive");
    let mut encoder = GzBuilder::new()
        .mtime(0)
        .write(file, Compression::default());
    let header = raw_tar_header("pax", b'x', 32 * 1024 * 1024);
    encoder.write_all(&header).expect("write PAX header");
    let zeros = [0_u8; 64 * 1024];
    for _ in 0..512 {
        encoder
            .write_all(&zeros)
            .expect("write compressible PAX body");
    }
    encoder.finish().expect("finish PAX archive");
    let destination = root.join("managed/pax-bomb");
    let error = import_development_context(DevelopmentContextImportRequest {
        archive_path: archive.clone(),
        expected_archive_sha256: sha256_file(&archive).expect("hash PAX archive"),
        expected_project_id: "pax-bomb".to_string(),
        expected_source_repositories: None,
        destination_root: destination.clone(),
    })
    .expect_err("PAX extension metadata must fail closed");
    assert!(error.to_string().contains("unsupported tar extension"));
    assert!(!destination.exists());
    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn materialization_rejects_large_current_tree_before_checkout() {
    let root = test_root("checkout-budget");
    let repository = root.join("repository");
    init_repository(&repository, "tracked.txt", "base\n");
    fs::write(repository.join("compressible.bin"), vec![0_u8; 1024 * 1024])
        .expect("write compressible blob");
    git(&repository, &["add", "compressible.bin"]);
    git(&repository, &["commit", "-m", "large compressed blob"]);
    let exported =
        one_repo_export(&root, &repository, "checkout-budget").expect("export large tree");
    let unpacked = root.join("unpacked");
    unpack_archive(&exported.archive_path, &unpacked);
    let destination = root.join("materialized");
    let error = prepare_repository(
        &exported.manifest.repositories[0],
        &unpacked,
        &destination,
        512 * 1024,
        u64::MAX,
    )
    .expect_err("checkout budget must reject the current tree");
    assert!(error
        .to_string()
        .contains("free disk available for checkout"));
    assert!(!destination.join("compressible.bin").exists());
    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn multi_repository_byte_budget_rejects_before_any_checkout() {
    let root = test_root("project-entry-budget");
    let primary = root.join("primary");
    let supporting = root.join("supporting");
    init_repository(&primary, "primary.txt", "");
    init_repository(&supporting, "supporting.txt", "");
    let archive = root.join("project-entry-budget.tar.gz");
    let exported = export_development_context(DevelopmentContextExportRequest {
        project_id: "project-entry-budget".to_string(),
        repositories: vec![
            DevelopmentRepositorySelection {
                workspace_id: "primary".to_string(),
                worktree_id: None,
                worktree_path: primary,
                role: DevelopmentRepositoryRole::Primary,
            },
            DevelopmentRepositorySelection {
                workspace_id: "supporting".to_string(),
                worktree_id: None,
                worktree_path: supporting,
                role: DevelopmentRepositoryRole::Supporting,
            },
        ],
        archive_path: archive.clone(),
    })
    .expect("export entry-budget fixture");
    let destination = root.join("managed/project-entry-budget");
    let error = super::import::import_development_context_with_budgets(
        DevelopmentContextImportRequest {
            archive_path: archive,
            expected_archive_sha256: exported.archive_sha256,
            expected_project_id: exported.manifest.project_id,
            expected_source_repositories: None,
            destination_root: destination.clone(),
        },
        12_000,
        u64::MAX,
    )
    .expect_err("project-wide byte budget must reject two repositories");
    assert!(error
        .to_string()
        .contains("free disk available for checkout"));
    assert!(!destination.exists());
    assert_no_import_temporaries(&root.join("managed"));
    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn overlay_allocation_bytes_count_toward_prepare_budget() {
    let root = test_root("overlay-entry-budget");
    let repository = root.join("repository");
    init_repository(&repository, "tracked.txt", "base\n");
    fs::create_dir(repository.join("nested")).expect("create nested overlay directory");
    fs::write(repository.join("nested/dirty.txt"), "dirty\n").expect("write untracked overlay");
    let exported = one_repo_export(&root, &repository, "overlay-entry-budget")
        .expect("export overlay budget fixture");
    let destination = root.join("managed/overlay-entry-budget");
    let error = super::import::import_development_context_with_budgets(
        DevelopmentContextImportRequest {
            archive_path: exported.archive_path,
            expected_archive_sha256: exported.archive_sha256,
            expected_project_id: exported.manifest.project_id,
            expected_source_repositories: None,
            destination_root: destination.clone(),
        },
        12_000,
        u64::MAX,
    )
    .expect_err("nested overlay must count toward the prepare budget");
    assert!(error.to_string().contains("repository overlay"));
    assert!(!destination.exists());
    assert_no_import_temporaries(&root.join("managed"));
    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn empty_repository_root_cannot_exceed_zero_remaining_budget() {
    let root = test_root("empty-root-budget");
    let repository = root.join("repository");
    fs::create_dir(&repository).expect("create empty repository");
    git(&repository, &["init", "-b", "main"]);
    git(
        &repository,
        &["config", "user.email", "tests@chariox.local"],
    );
    git(&repository, &["config", "user.name", "Chariox Tests"]);
    git(&repository, &["commit", "--allow-empty", "-m", "empty"]);
    let exported =
        one_repo_export(&root, &repository, "empty-root-budget").expect("export empty repository");
    let destination = root.join("managed/empty-root-budget");
    let error = super::import::import_development_context_with_budgets(
        DevelopmentContextImportRequest {
            archive_path: exported.archive_path,
            expected_archive_sha256: exported.archive_sha256,
            expected_project_id: exported.manifest.project_id,
            expected_source_repositories: None,
            destination_root: destination.clone(),
        },
        0,
        0,
    )
    .expect_err("repository root must count against zero remaining budget");
    assert!(error.to_string().contains("repository root"));
    assert!(!destination.exists());
    assert_no_import_temporaries(&root.join("managed"));
    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn isolated_git_commands_remove_hostile_repository_environment() {
    let root = test_root("isolated-git-environment");
    let repository = root.join("repository");
    let decoy = root.join("decoy");
    init_repository(&repository, "tracked.txt", "base\n");
    init_repository(&decoy, "decoy.txt", "decoy\n");
    let mut command = Command::new("git");
    command
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(&repository)
        .env("GIT_DIR", decoy.join(".git"))
        .env("GIT_WORK_TREE", &decoy);
    super::git::configure_isolated_git_environment(&mut command);
    let output = command.output().expect("run isolated Git command");
    assert!(output.status.success());
    assert_eq!(
        PathBuf::from(
            String::from_utf8(output.stdout)
                .expect("Git path UTF-8")
                .trim()
        ),
        fs::canonicalize(&repository).expect("canonical repository")
    );
    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn bundle_verification_rejects_oversized_header_lines() {
    let root = test_root("bundle-header-cap");
    let repository = root.join("repository");
    init_repository(&repository, "tracked.txt", "base\n");
    let bundle = root.join("oversized.bundle");
    let mut bytes = b"# v2 git bundle\n".to_vec();
    bytes.extend(std::iter::repeat_n(b'a', MAX_GIT_BUNDLE_HEADER_BYTES + 1));
    fs::write(&bundle, bytes).expect("write oversized bundle header");
    let error = verify_git_bundle(
        &repository,
        &bundle,
        &git_text_test(&repository, &["rev-parse", "HEAD"]),
    )
    .expect_err("oversized bundle header must fail closed");
    assert!(error.to_string().contains("bundle header exceeds"));
    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn published_import_receipt_recovers_an_import_after_process_restart() {
    let root = test_root("publication-recovery");
    let repository = root.join("repository");
    init_repository(&repository, "tracked.txt", "base\n");
    let exported = one_repo_export(&root, &repository, "publication-recovery")
        .expect("export publication fixture");
    let request = DevelopmentContextImportRequest {
        archive_path: exported.archive_path,
        expected_archive_sha256: exported.archive_sha256,
        expected_project_id: "project-publication-recovery".to_string(),
        expected_source_repositories: None,
        destination_root: root.join("managed/project"),
    };
    let receipt = import_development_context_with_publication(
        request.clone(),
        "ctx_publication_recovery".to_string(),
    )
    .expect("publish development context with receipt");

    let recovered = recover_development_context_publication(&request, "ctx_publication_recovery")
        .expect("recover published context")
        .expect("published receipt");
    assert_eq!(recovered, receipt);
    assert_eq!(recovered.repositories.len(), 1);
    assert_eq!(
        git_text_test(
            &recovered.repositories[0].destination_path,
            &["rev-parse", "HEAD"]
        ),
        recovered.repositories[0].head_sha
    );
    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn failed_transfer_cleanup_removes_only_its_receipted_publication() {
    let root = test_root("failed-publication-cleanup");
    let repository = root.join("repository");
    init_repository(&repository, "tracked.txt", "base\n");
    let exported = one_repo_export(&root, &repository, "failed-publication-cleanup")
        .expect("export cleanup fixture");
    let destination_root = root.join("managed/project");
    import_development_context_with_publication(
        DevelopmentContextImportRequest {
            archive_path: exported.archive_path,
            expected_archive_sha256: exported.archive_sha256,
            expected_project_id: "project-failed-publication-cleanup".to_string(),
            expected_source_repositories: None,
            destination_root: destination_root.clone(),
        },
        "ctx_failed_publication".to_string(),
    )
    .expect("publish cleanup fixture");

    let error = cleanup_development_context_publication(&destination_root, "ctx_other")
        .expect_err("different publication must not be removed");
    assert!(matches!(
        error,
        DaemonError::ManagedContext {
            code: "invalid_managed_context",
            retryable: false,
            ..
        }
    ));
    assert!(destination_root.exists());
    cleanup_development_context_publication(&destination_root, "ctx_failed_publication")
        .expect("remove exact failed publication");
    assert!(!destination_root.exists());
    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn managed_materialization_requires_the_explicit_trusted_control_parent() {
    let root = test_root("managed-root-seam");
    let trusted_parent = root.join("trusted/managed-context-workspaces");
    let untrusted_parent = root.join("untrusted/managed-context-workspaces");
    fs::create_dir_all(&trusted_parent).expect("create trusted control parent");
    fs::create_dir_all(&untrusted_parent).expect("create untrusted control parent");
    let control = untrusted_parent.join("publication");
    assert_eq!(
        super::import::managed_materialization_root_for_control(&control, Some(&trusted_parent),)
            .expect("validate trusted control parent"),
        None
    );
    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn path1_materializes_into_the_repository_root_around_its_chariox_home() {
    let _lock = crate::env_lock::lock();
    let names = [
        crate::managed_bootstrap::MANAGED_PROVIDER_TOPOLOGY_ENV,
        crate::managed_bootstrap::MANAGED_REPOSITORY_ROOT_ENV,
        "CHARIOX_HOME",
        "CHARIOX_PUBLICATION_CONTROL_STATE_DIR",
    ];
    let previous = names.map(|name| (name, std::env::var_os(name)));
    let root = test_root("path1-repository-root");
    let home = fs::canonicalize(root.clone()).unwrap().join("home");
    let workspaces = home.join(".chariox/kernels/kernel-1/managed-context-workspaces");
    let control = root.join("control");
    fs::create_dir_all(&workspaces).expect("create Path-1 transfer workspaces");
    fs::create_dir_all(control.join("managed-context-workspaces")).expect("create control root");
    fs::create_dir_all(home.join(".chariox/work")).expect("create protected root");
    super::register_transfer_workspaces_parent(workspaces.clone());
    std::env::remove_var(names[3]);
    std::env::set_var(names[0], "path1");
    std::env::set_var(names[1], &home);
    std::env::set_var(names[2], home.join(".chariox"));
    let resolve = || {
        let trusted = super::import::trusted_managed_control_parent()?;
        trusted
            .map(|trusted| {
                super::import::managed_materialization_root_for_control(
                    &trusted.join("ctx_publication"),
                    Some(&trusted),
                )
            })
            .transpose()
    };

    let path1 = resolve();
    std::env::set_var(names[1], home.join(".chariox/work"));
    let protected_root = resolve();
    std::env::set_var(names[1], &home);
    std::env::set_var(names[3], &control);
    let explicit_control = super::import::trusted_managed_control_parent();
    std::env::remove_var(names[3]);
    std::env::set_var(names[0], "shared_host");
    let shared_host = super::import::trusted_managed_control_parent();
    for (name, value) in previous {
        match value {
            Some(value) => std::env::set_var(name, value),
            None => std::env::remove_var(name),
        }
    }

    assert_eq!(
        path1.expect("resolve Path-1 root"),
        Some(Some(home.clone()))
    );
    assert!(
        protected_root.is_err(),
        "a repository root inside CHARIOX_HOME stays refused"
    );
    assert_eq!(
        explicit_control.expect("explicit control root"),
        Some(fs::canonicalize(control.join("managed-context-workspaces")).unwrap())
    );
    assert_eq!(shared_host.expect("shared host without control root"), None);
    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn managed_materialization_uses_the_bootstrap_repository_root() {
    crate::test_support::isolated_env_test!();
    let _lock = crate::env_lock::lock();
    let previous = std::env::var_os(crate::managed_bootstrap::MANAGED_REPOSITORY_ROOT_ENV);
    let root = test_root("managed-configured-root");
    let repository_root = root.join("user-selected workspaces");
    let trusted_parent = root.join("control/managed-context-workspaces");
    fs::create_dir_all(&repository_root).expect("create configured repository root");
    fs::create_dir_all(&trusted_parent).expect("create trusted control parent");
    std::env::set_var(
        crate::managed_bootstrap::MANAGED_REPOSITORY_ROOT_ENV,
        &repository_root,
    );

    let resolved = super::import::managed_materialization_root_for_control(
        &trusted_parent.join("publication"),
        Some(&trusted_parent),
    )
    .expect("resolve configured repository root")
    .expect("managed materialization root");
    assert_eq!(resolved, fs::canonicalize(&repository_root).unwrap());

    match previous {
        Some(value) => {
            std::env::set_var(crate::managed_bootstrap::MANAGED_REPOSITORY_ROOT_ENV, value)
        }
        None => std::env::remove_var(crate::managed_bootstrap::MANAGED_REPOSITORY_ROOT_ENV),
    }
    fs::remove_dir_all(root).expect("remove test root");
}

#[cfg(unix)]
#[test]
fn managed_import_rejects_repository_root_alias_into_kernel_state_before_copy() {
    use std::os::unix::fs::symlink;

    let _lock = crate::env_lock::lock();
    let root = test_root("managed-root-state-alias");
    let control_state = root.join("control-state");
    let control_parent = control_state.join("managed-context-workspaces");
    let chariox_home = root.join("home/.chariox");
    let protected_repositories = chariox_home.join("repositories");
    let root_alias = root.join("alias");
    let selected_root = root_alias.join("repositories");
    fs::create_dir_all(&control_parent).expect("create control parent");
    fs::create_dir_all(&protected_repositories).expect("create protected repository fixture");
    symlink(&chariox_home, &root_alias).expect("alias protected state ancestor");

    let source = root.join("source-project");
    init_repository(&source, "tracked.txt", "source remains separate\n");
    let exported = one_repo_export(&root, &source, "managed-root-state-alias")
        .expect("export source repository");
    let _environment = ManagedPublicationEnvGuard::set(&control_state, &selected_root);
    let _state_home =
        TestEnvironmentVariableGuard::set("CHARIOX_HOME", Some(chariox_home.as_os_str()));

    let error = import_development_context_with_publication(
        DevelopmentContextImportRequest {
            archive_path: exported.archive_path,
            expected_archive_sha256: exported.archive_sha256,
            expected_project_id: "project-managed-root-state-alias".to_string(),
            expected_source_repositories: None,
            destination_root: control_parent.join("transfer-1"),
        },
        "transfer-1".to_string(),
    )
    .expect_err("custom root resolving inside kernel state must fail before copy");
    assert!(
        error
            .to_string()
            .contains("protected Chariox service state"),
        "unexpected import rejection: {error}"
    );
    assert!(matches!(error, DaemonError::ManagedContext { .. }));
    assert!(!protected_repositories.join("source-project").exists());
    assert!(!control_parent.join("transfer-1").exists());

    drop(_state_home);
    drop(_environment);
    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn managed_import_rejects_protected_repository_destination_below_allowed_root() {
    let _lock = crate::env_lock::lock();
    let root = test_root("managed-protected-repository-destination");
    let control_state = root.join("control-state");
    let control_parent = control_state.join("managed-context-workspaces");
    let repository_root = root.join("selected-root");
    let protected_destination = repository_root.join("chariox");
    fs::create_dir_all(&control_parent).expect("create control parent");
    fs::create_dir_all(&repository_root).expect("create selected repository root");

    let source = root.join("chariox");
    init_repository(&source, "tracked.txt", "source remains separate\n");
    let exported =
        one_repo_export(&root, &source, "protected-destination").expect("export source repository");
    let _environment = ManagedPublicationEnvGuard::set(&control_state, &repository_root);
    let _protected_root = TestEnvironmentVariableGuard::set(
        "CHARIOX_MANAGED_SLICE_SERVICE_ROOT",
        Some(protected_destination.as_os_str()),
    );

    let error = import_development_context_with_publication(
        DevelopmentContextImportRequest {
            archive_path: exported.archive_path,
            expected_archive_sha256: exported.archive_sha256,
            expected_project_id: "project-protected-destination".to_string(),
            expected_source_repositories: None,
            destination_root: control_parent.join("transfer-1"),
        },
        "transfer-1".to_string(),
    )
    .expect_err("protected final repository destination must fail before copy");
    assert!(
        error
            .to_string()
            .contains("protected Chariox service state"),
        "unexpected import rejection: {error}"
    );
    assert!(matches!(error, DaemonError::ManagedContext { .. }));
    assert!(!protected_destination.exists());
    assert!(!control_parent.join("transfer-1").exists());

    drop(_protected_root);
    drop(_environment);
    fs::remove_dir_all(root).expect("remove test root");
}

#[cfg(unix)]
#[test]
fn interrupted_materialization_recovers_the_directory_published_after_intent() {
    let root = test_root("materialization-crash-after-rename");
    let staging = root.join("staging");
    let source = root.join("source");
    let destination = root.join("workspace");
    fs::create_dir_all(&staging).expect("create staging");
    fs::create_dir_all(&source).expect("create source");
    fs::write(source.join("canary.txt"), "owned\n").expect("write source canary");
    super::import::test_recover_pending_materialization_after_rename(
        &staging,
        &source,
        &destination,
    )
    .expect("recover crash after rename");
    assert!(!destination.exists());
    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn rolling_back_a_project_directory_removes_only_what_the_publication_created() {
    let root = test_root("unit-root-rollback");
    let staging = root.join("staging");
    let unit_root = root.join("repositories/project-1");
    fs::create_dir_all(&staging).expect("create staging");
    fs::create_dir_all(unit_root.parent().unwrap()).expect("create repository root");

    // The crash came before the directory was created.
    super::import::test_roll_back_unit_root(&staging, &unit_root)
        .expect("a Project directory not created yet needs no rollback");

    // The crash came after it was created and before anything landed in it.
    fs::create_dir(&unit_root).expect("create Project directory");
    super::import::test_roll_back_unit_root(&staging, &unit_root)
        .expect("an empty Project directory is removed");
    assert!(!unit_root.exists());

    // Something else of the user's is in it: it stays, and the rollback says so.
    fs::create_dir(&unit_root).expect("create Project directory");
    fs::write(unit_root.join("notes.txt"), "mine\n").expect("write user file");
    let error = super::import::test_roll_back_unit_root(&staging, &unit_root)
        .expect_err("a Project directory with other content is not removed");
    assert!(error
        .to_string()
        .contains("remove managed Project directory"));
    assert_eq!(
        fs::read_to_string(unit_root.join("notes.txt")).unwrap(),
        "mine\n"
    );
    fs::remove_dir_all(root).expect("remove test root");
}

#[cfg(unix)]
#[test]
fn materialization_cleanup_rejects_an_adversarial_replacement() {
    let root = test_root("materialization-replacement");
    let staging = root.join("staging");
    let source = root.join("source");
    let destination = root.join("workspace");
    let replacement = root.join("replacement");
    fs::create_dir_all(&staging).expect("create staging");
    fs::create_dir_all(&source).expect("create source");
    fs::write(source.join("owned.txt"), "owned\n").expect("write source");
    fs::create_dir_all(&replacement).expect("create replacement");
    fs::write(replacement.join("attacker-canary.txt"), "retain\n")
        .expect("write replacement canary");
    let error = super::import::test_reject_replaced_materialization(
        &staging,
        &source,
        &destination,
        &replacement,
    )
    .expect_err("replacement identity must be rejected");
    assert!(error.to_string().contains("identity changed"));
    assert!(destination.join("attacker-canary.txt").exists());
    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn deterministic_import_validation_errors_are_not_retryable() {
    let error = import_development_context(DevelopmentContextImportRequest {
        archive_path: PathBuf::from("/unused/invalid-context.tar.gz"),
        expected_archive_sha256: "not-a-sha256".to_string(),
        expected_project_id: "project-1".to_string(),
        expected_source_repositories: None,
        destination_root: PathBuf::from("/unused/destination"),
    })
    .expect_err("invalid digest should fail before filesystem access");
    assert!(matches!(
        error,
        DaemonError::ManagedContext {
            code: "invalid_managed_context",
            retryable: false,
            ..
        }
    ));
}

fn one_repo_export(
    root: &Path,
    repository: &Path,
    label: &str,
) -> Result<DevelopmentContextExportResult, DaemonError> {
    export_development_context(DevelopmentContextExportRequest {
        project_id: format!("project-{label}"),
        repositories: vec![DevelopmentRepositorySelection {
            workspace_id: "workspace".to_string(),
            worktree_id: None,
            worktree_path: repository.to_path_buf(),
            role: DevelopmentRepositoryRole::Primary,
        }],
        archive_path: root.join(format!("{label}.tar.gz")),
    })
}

fn assert_file_state_bytes(unpacked: &Path, state: &DevelopmentFileState, expected: &[u8]) {
    let DevelopmentFileState::File { object_path, .. } = state else {
        panic!("expected file state, got {state:?}");
    };
    assert_eq!(
        fs::read(unpacked.join(object_path)).expect("read overlay object"),
        expected
    );
}

fn unpack_archive(archive: &Path, destination: &Path) {
    fs::create_dir_all(destination).expect("create unpack destination");
    let file = File::open(archive).expect("open archive");
    tar::Archive::new(GzDecoder::new(file))
        .unpack(destination)
        .expect("unpack archive");
}

fn raw_tar_header(path: &str, entry_type: u8, size: u64) -> [u8; 512] {
    let mut header = [0_u8; 512];
    header[..path.len()].copy_from_slice(path.as_bytes());
    header[100..108].copy_from_slice(b"0000600\0");
    header[108..116].copy_from_slice(b"0000000\0");
    header[116..124].copy_from_slice(b"0000000\0");
    header[124..136].copy_from_slice(format!("{size:011o}\0").as_bytes());
    header[136..148].copy_from_slice(b"00000000000\0");
    header[148..156].fill(b' ');
    header[156] = entry_type;
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    let checksum = header.iter().map(|byte| *byte as u64).sum::<u64>();
    header[148..156].copy_from_slice(format!("{checksum:06o}\0 ").as_bytes());
    header
}

fn init_repository(path: &Path, file: &str, contents: &str) {
    fs::create_dir_all(path).expect("create repository");
    git(path, &["init", "-b", "main"]);
    git(path, &["config", "user.email", "tests@chariox.local"]);
    git(path, &["config", "user.name", "Chariox Tests"]);
    fs::write(path.join(file), contents).expect("write repository file");
    git(path, &["add", file]);
    git(path, &["commit", "-m", "initial"]);
}

fn git(path: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(args)
        .current_dir(path)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn git_in(path: &Path, args: &[&str]) {
    git(path, args);
}

fn git_text_test(path: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(path)
        .output()
        .expect("run git");
    assert!(output.status.success());
    String::from_utf8(output.stdout)
        .expect("git text")
        .trim()
        .to_string()
}

fn git_status_test(path: &Path, args: &[&str]) -> bool {
    Command::new("git")
        .args(args)
        .current_dir(path)
        .status()
        .expect("run git status command")
        .success()
}

fn test_root(label: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "chariox-managed-context-{label}-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir_all(&path).expect("create test root");
    // Managed roots are compared by their canonical path; on macOS temp_dir()
    // sits behind the /var -> /private/var symlink.
    fs::canonicalize(&path).expect("resolve test root")
}

fn assert_no_export_temporaries(root: &Path) {
    let temporary = fs::read_dir(root)
        .expect("read test root")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .find(|name| name.starts_with(".tmp-chariox-managed-context"));
    assert_eq!(temporary, None);
}

fn assert_no_import_temporaries(root: &Path) {
    let temporary = fs::read_dir(root)
        .expect("read import parent")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .find(|name| name.starts_with(".tmp-chariox-context-import"));
    assert_eq!(temporary, None);
}

#[cfg(unix)]
#[test]
fn publication_cleanup_rejects_a_replaced_symlink_ancestor() {
    use std::os::unix::fs::symlink;

    let root = test_root("cleanup-symlink-ancestor");
    let bound_parent = root.join("bound-parent");
    let moved_parent = root.join("moved-parent");
    let outside_parent = root.join("outside-parent");
    fs::create_dir_all(&bound_parent).expect("create bound parent");
    fs::create_dir_all(&outside_parent).expect("create outside parent");
    let canonical_parent = fs::canonicalize(&bound_parent).expect("canonical bound parent");
    let destination_root = canonical_parent.join("destination");
    let publication_id = "publication-1";
    let outside_staging = outside_parent.join(format!(
        ".tmp-chariox-context-import-{publication_id}.staging"
    ));
    fs::create_dir(&outside_staging).expect("create outside staging canary");
    fs::rename(&bound_parent, &moved_parent).expect("move bound parent");
    symlink(&outside_parent, &bound_parent).expect("replace parent with symlink");

    let error = cleanup_development_context_publication_staging(&destination_root, publication_id)
        .expect_err("changed ancestor binding must reject cleanup");
    assert!(matches!(
        error,
        DaemonError::ManagedContext {
            code: "invalid_managed_context",
            retryable: false,
            ..
        }
    ));
    assert!(outside_staging.exists());
    fs::remove_file(&bound_parent).expect("remove parent symlink");
    fs::remove_dir_all(root).expect("remove test root");
}

fn many_repository_selections(root: &Path, count: usize) -> Vec<DevelopmentRepositorySelection> {
    (0..count)
        .map(|index| {
            let path = root.join(format!("repo-{index}"));
            init_repository(&path, "tracked.txt", "base\n");
            DevelopmentRepositorySelection {
                workspace_id: format!("repo-{index}"),
                worktree_id: None,
                worktree_path: path,
                role: if index == 0 {
                    DevelopmentRepositoryRole::Primary
                } else {
                    DevelopmentRepositoryRole::Supporting
                },
            }
        })
        .collect()
}

#[test]
fn development_context_round_trips_more_repositories_than_the_old_total() {
    // Old total: 32 repositories.
    let root = test_root("many-repositories");
    let archive = root.join("many.tar.gz");
    let exported = export_development_context(DevelopmentContextExportRequest {
        project_id: "many-repositories".to_string(),
        repositories: many_repository_selections(&root, 33),
        archive_path: archive.clone(),
    })
    .expect("a larger repository set must export while the machine has room");
    assert_eq!(exported.manifest.repositories.len(), 33);
    let imported = import_development_context(DevelopmentContextImportRequest {
        archive_path: archive,
        expected_archive_sha256: exported.archive_sha256,
        expected_project_id: exported.manifest.project_id,
        expected_source_repositories: None,
        destination_root: root.join("managed/many-repositories"),
    })
    .expect("the receiver verifies the digest and imports every repository");
    assert_eq!(imported.repositories.len(), 33);
    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn development_import_refuses_only_when_the_destination_lacks_room() {
    let root = test_root("destination-without-room");
    let archive = root.join("room.tar.gz");
    let exported = export_development_context(DevelopmentContextExportRequest {
        project_id: "destination-without-room".to_string(),
        repositories: many_repository_selections(&root, 1),
        archive_path: archive.clone(),
    })
    .expect("export");
    let destination = root.join("managed/destination-without-room");
    let request = |archive: PathBuf| DevelopmentContextImportRequest {
        archive_path: archive,
        expected_archive_sha256: exported.archive_sha256.clone(),
        expected_project_id: exported.manifest.project_id.clone(),
        expected_source_repositories: None,
        destination_root: destination.clone(),
    };
    let error = crate::managed_context::limits::with_free_disk(0, || {
        import_development_context(request(archive.clone()))
    })
    .expect_err("a full destination volume must refuse the import");
    assert!(error.to_string().contains("free space on that volume"));
    assert!(!destination.exists());
    assert_no_import_temporaries(&root.join("managed"));
    import_development_context(request(archive))
        .expect("the same import succeeds once there is room");
    fs::remove_dir_all(root).expect("remove test root");
}

/// Exports a repository holding one incompressible file and returns the import request for it.
fn noise_import_request(
    name: &str,
    file_bytes: usize,
) -> (PathBuf, DevelopmentContextImportRequest, PathBuf) {
    let root = test_root(name);
    let repository = root.join("repo");
    init_repository(&repository, "tracked.txt", "base\n");
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let noise: Vec<u8> = (0..file_bytes)
        .map(|_| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) as u8
        })
        .collect();
    fs::write(repository.join("noise.bin"), noise).expect("write incompressible file");
    git(&repository, &["add", "noise.bin"]);
    git(&repository, &["commit", "-m", "noise"]);
    let archive = root.join("noise.tar.gz");
    let exported = export_development_context(DevelopmentContextExportRequest {
        project_id: name.to_string(),
        repositories: vec![DevelopmentRepositorySelection {
            workspace_id: "repo".to_string(),
            worktree_id: None,
            worktree_path: repository,
            role: DevelopmentRepositoryRole::Primary,
        }],
        archive_path: archive.clone(),
    })
    .expect("export");
    let destination = root.join(format!("managed/{name}"));
    let request = DevelopmentContextImportRequest {
        archive_path: archive,
        expected_archive_sha256: exported.archive_sha256,
        expected_project_id: exported.manifest.project_id,
        expected_source_repositories: None,
        destination_root: destination.clone(),
    };
    (root, request, destination)
}

#[test]
fn development_import_checks_checkout_room_before_and_after_cloning() {
    {
        // Development import rechecks checkout room after staging and cloning.
        use crate::managed_context::limits::{with_volume, DISK_RESERVE_BYTES};
        const FILE_BYTES: usize = 2 << 20;
        let (root, request, destination) =
            noise_import_request("checkout-after-staging", FILE_BYTES);
        // Room for the extracted artifacts and the clone, but not for the checkout that follows them:
        // admission measured before staging would let the checkout fill the volume.
        let capacity = DISK_RESERVE_BYTES + (FILE_BYTES as u64) * 13 / 4;
        let error = with_volume(&root.join("managed"), capacity, || {
            import_development_context(request)
        })
        .expect_err("the checkout must be refused once staging has consumed the room");
        assert!(error.to_string().contains("free space on"), "{error}");
        assert!(!destination.exists());
        assert_no_import_temporaries(&root.join("managed"));
        fs::remove_dir_all(root).expect("remove test root");
    }
    {
        // Development import refuses a clone that does not fit before launching git.
        use crate::managed_context::limits::{with_volume, DISK_RESERVE_BYTES};
        const FILE_BYTES: usize = 2 << 20;
        let (root, request, destination) = noise_import_request("clone-without-room", FILE_BYTES);
        // Room for the archive snapshot and extracted artifacts, not for Git to duplicate the pack.
        let capacity = DISK_RESERVE_BYTES + (FILE_BYTES as u64) * 11 / 4;
        let error = with_volume(&root.join("managed"), capacity, || {
            import_development_context(request)
        })
        .expect_err("the clone must be refused before Git fills the volume");
        assert!(
            error
                .to_string()
                .contains("development context repository clone"),
            "{error}"
        );
        assert!(!destination.exists());
        assert_no_import_temporaries(&root.join("managed"));
        fs::remove_dir_all(root).expect("remove test root");
    }
}

// Dirty files larger than the room left refuse cleanly before the volume fills: every staged
// object is admitted against its own volume with the reserve, including a second verification pass.
#[test]
fn development_export_refuses_dirty_files_that_do_not_fit_before_filling_the_volume() {
    use crate::managed_context::limits::{tree_size, with_volume, DISK_RESERVE_BYTES};
    const FILE_BYTES: usize = 1 << 20;
    let root = test_root("overlay-staging-room");
    let repository = root.join("repo");
    init_repository(&repository, "tracked.txt", "base\n");
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    for index in 0..4 {
        let noise: Vec<u8> = (0..FILE_BYTES)
            .map(|_| {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                (seed >> 33) as u8
            })
            .collect();
        fs::write(repository.join(format!("dirty-{index}.bin")), noise).expect("write dirty file");
    }
    let archive_dir = root.join("out");
    fs::create_dir_all(&archive_dir).expect("archive dir");
    let capacity = DISK_RESERVE_BYTES + (FILE_BYTES as u64) * 5 / 2;
    let error = with_volume(&archive_dir, capacity, || {
        export_development_context(DevelopmentContextExportRequest {
            project_id: "overlay-staging-room".to_string(),
            repositories: vec![DevelopmentRepositorySelection {
                workspace_id: "repo".to_string(),
                worktree_id: None,
                worktree_path: repository.clone(),
                role: DevelopmentRepositoryRole::Primary,
            }],
            archive_path: archive_dir.join("context.tar.gz"),
        })
    })
    .expect_err("four 1 MiB dirty files do not fit 2.5 MiB of room");
    // The refusal names the staging step, not the archive written after it.
    assert!(
        error
            .to_string()
            .contains("repository dirty overlay needs more than"),
        "{error}"
    );
    assert!(
        error.to_string().contains("free space on that volume"),
        "{error}"
    );
    assert!(tree_size(&archive_dir) <= (FILE_BYTES as u64) * 5 / 2);
    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn development_export_admits_the_compressed_archive_not_a_second_raw_copy() {
    use crate::managed_context::limits::{tree_size, with_volume, DISK_RESERVE_BYTES};
    const FILE_BYTES: usize = 4 << 20;
    let root = test_root("compressible-export");
    let repository = root.join("repo");
    init_repository(&repository, "tracked.txt", "base\n");
    // Dirty and highly compressible: the overlay is large raw but tiny once gzipped.
    fs::write(repository.join("dirty.txt"), vec![b'a'; FILE_BYTES]).expect("write dirty file");
    let archive_dir = root.join("out");
    fs::create_dir_all(&archive_dir).expect("archive dir");
    let export = |archive: &str| {
        export_development_context(DevelopmentContextExportRequest {
            project_id: "compressible-export".to_string(),
            repositories: vec![DevelopmentRepositorySelection {
                workspace_id: "repo".to_string(),
                worktree_id: None,
                worktree_path: repository.clone(),
                role: DevelopmentRepositoryRole::Primary,
            }],
            archive_path: archive_dir.join(archive),
        })
    };
    // Room for the staged raw artifacts and the small archive, not for another raw copy.
    let capacity = DISK_RESERVE_BYTES + tree_size(&archive_dir) + (FILE_BYTES as u64) * 3 / 2;
    with_volume(&archive_dir, capacity, || export("compressed.tar.gz"))
        .expect("a compressible export fits when only the archive's bytes are needed");
    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn row284_development_export_and_import_preserve_and_validate_project_name() {
    let root = test_root("row284-project-name");
    let repository = root.join("repo-dir");
    init_repository(&repository, "tracked.txt", "base\n");
    let archive_path = root.join("named.tar.gz");
    let request = || DevelopmentContextExportRequest {
        project_id: "proj-row284".to_string(),
        repositories: vec![DevelopmentRepositorySelection {
            workspace_id: "repo-dir".to_string(),
            worktree_id: None,
            worktree_path: repository.clone(),
            role: DevelopmentRepositoryRole::Primary,
        }],
        archive_path: archive_path.clone(),
    };

    // Invalid project names are refused on export.
    for invalid in ["", "   ", "bad\nname", &"a".repeat(121)] {
        let error = export_development_context_with_vault(request(), Some(invalid), None)
            .expect_err("invalid project name must be refused");
        assert!(
            error.to_string().contains("project name"),
            "{invalid:?}: {error}"
        );
    }

    let exported = export_development_context_with_vault(request(), Some("  path1-small  "), None)
        .expect("export with valid project name should succeed");
    assert_eq!(
        exported.manifest.project_name.as_deref(),
        Some("path1-small")
    );

    let destination_root = root.join("imported");
    let import_request = DevelopmentContextImportRequest {
        archive_path: exported.archive_path.clone(),
        expected_archive_sha256: exported.archive_sha256.clone(),
        expected_project_id: "proj-row284".to_string(),
        expected_source_repositories: None,
        destination_root: destination_root.clone(),
    };
    let receipt = import_development_context_with_publication(
        import_request.clone(),
        "pub-row284".to_string(),
    )
    .expect("import with project name should succeed");
    assert_eq!(receipt.project_name.as_deref(), Some("path1-small"));

    let recovered = recover_development_context_publication(&import_request, "pub-row284")
        .expect("recover publication receipt")
        .expect("receipt exists");
    assert_eq!(recovered.project_name.as_deref(), Some("path1-small"));

    // Tampered receipt with invalid project name is rejected.
    let receipt_path = destination_root.join(".chariox-managed-import-receipt.json");
    let mut tampered: serde_json::Value =
        serde_json::from_slice(&fs::read(&receipt_path).expect("read receipt")).expect("json");
    tampered["projectName"] = serde_json::json!("bad\x00name");
    fs::write(
        &receipt_path,
        serde_json::to_vec(&tampered).expect("encode"),
    )
    .expect("write");
    let tampered_err = recover_development_context_publication(&import_request, "pub-row284")
        .expect_err("tampered receipt with control chars in projectName must fail");
    assert!(
        tampered_err.to_string().contains("project name"),
        "{tampered_err}"
    );
    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn row285_development_export_and_import_preserve_git_info_exclude_and_linked_worktree() {
    let root = test_root("row285-info-exclude");
    let repository = root.join("path1-small");
    init_repository(&repository, "README.md", "path1\n");

    // 1. Default boilerplate `.git/info/exclude` (only comments & blank lines) produces None.
    let default_export = export_development_context(DevelopmentContextExportRequest {
        project_id: "proj-default-exclude".to_string(),
        repositories: vec![DevelopmentRepositorySelection {
            workspace_id: "ws-default".to_string(),
            worktree_id: None,
            worktree_path: repository.clone(),
            role: DevelopmentRepositoryRole::Primary,
        }],
        archive_path: root.join("default.tar.gz"),
    })
    .expect("export repo with default info/exclude");
    assert_eq!(default_export.manifest.repositories[0].info_exclude, None);

    // 2. Custom `.git/info/exclude` rules (including common ignore patterns like `.env` and `*.pem`)
    // travel through export -> credential-free admission -> import and keep `git status` clean.
    fs::write(repository.join(".charioxignore"), "!.path1-note\n").expect("write .charioxignore");
    git(&repository, &["add", ".charioxignore"]);
    git(&repository, &["commit", "-m", "add charioxignore"]);
    let exclude_rules = "# local excludes\n.path1-setup\n.path1-head\n.path1-note\n.env\n*.pem\n";
    fs::write(repository.join(".git/info/exclude"), exclude_rules).expect("write info/exclude");
    fs::write(repository.join(".path1-setup"), "setup\n").expect("write setup marker");
    fs::write(repository.join(".path1-head"), "head\n").expect("write head marker");
    fs::write(repository.join(".path1-note"), "note\n").expect("write note marker");
    assert_eq!(git_text_test(&repository, &["status", "--porcelain"]), "");

    let custom_export = export_development_context(DevelopmentContextExportRequest {
        project_id: "proj-custom-exclude".to_string(),
        repositories: vec![DevelopmentRepositorySelection {
            workspace_id: "ws-custom".to_string(),
            worktree_id: None,
            worktree_path: repository.clone(),
            role: DevelopmentRepositoryRole::Primary,
        }],
        archive_path: root.join("custom.tar.gz"),
    })
    .expect("export repo with custom info/exclude");
    assert_eq!(
        custom_export.manifest.repositories[0]
            .info_exclude
            .as_deref(),
        Some(exclude_rules)
    );
    crate::managed_context::credential_free::validate_development_archive(
        &custom_export.archive_path,
        "proj-custom-exclude",
        None,
    )
    .expect("clean git info/exclude rules pass credential-free scan");

    let imported = import_development_context(DevelopmentContextImportRequest {
        archive_path: custom_export.archive_path.clone(),
        expected_archive_sha256: custom_export.archive_sha256.clone(),
        expected_project_id: "proj-custom-exclude".to_string(),
        expected_source_repositories: None,
        destination_root: root.join("managed/custom"),
    })
    .expect("import repo with custom info/exclude");
    let target_repo = &imported.repositories[0].destination_path;
    assert_eq!(
        fs::read_to_string(target_repo.join(".git/info/exclude")).expect("read target exclude"),
        exclude_rules
    );
    assert!(target_repo.join(".path1-note").is_file());
    fs::write(target_repo.join(".path1-setup"), "target setup\n").expect("write target setup");
    fs::write(target_repo.join(".path1-head"), "target head\n").expect("write target head");
    assert_eq!(git_text_test(target_repo, &["status", "--porcelain"]), "");
    let ignored = git_text_test(
        target_repo,
        &[
            "check-ignore",
            "-v",
            ".path1-setup",
            ".path1-head",
            ".path1-note",
        ],
    );
    assert_eq!(ignored.lines().count(), 3);
    assert!(
        ignored
            .lines()
            .all(|line| line.contains(".git/info/exclude")),
        "expected .git/info/exclude matches, got: {ignored}"
    );

    // 3. Linked git worktree resolves `<git-common-dir>/info/exclude` and preserves it.
    let linked = root.join("linked-worktree");
    git(
        &repository,
        &[
            "worktree",
            "add",
            "-b",
            "linked-branch",
            linked.to_str().expect("utf8 linked path"),
        ],
    );
    let linked_export = export_development_context(DevelopmentContextExportRequest {
        project_id: "proj-linked-exclude".to_string(),
        repositories: vec![DevelopmentRepositorySelection {
            workspace_id: "ws-linked".to_string(),
            worktree_id: Some("wt-1".to_string()),
            worktree_path: linked.clone(),
            role: DevelopmentRepositoryRole::Primary,
        }],
        archive_path: root.join("linked.tar.gz"),
    })
    .expect("export linked worktree with common info/exclude");
    assert_eq!(
        linked_export.manifest.repositories[0]
            .info_exclude
            .as_deref(),
        Some(exclude_rules)
    );
    let linked_import = import_development_context(DevelopmentContextImportRequest {
        archive_path: linked_export.archive_path.clone(),
        expected_archive_sha256: linked_export.archive_sha256.clone(),
        expected_project_id: "proj-linked-exclude".to_string(),
        expected_source_repositories: None,
        destination_root: root.join("managed/linked"),
    })
    .expect("import linked worktree with info/exclude");
    assert_eq!(
        fs::read_to_string(
            linked_import.repositories[0]
                .destination_path
                .join(".git/info/exclude")
        )
        .expect("read linked target exclude"),
        exclude_rules
    );

    // 4. Credential-bearing info/exclude is refused by credential-free admission.
    let fake_token = format!("ghp_{}", "a".repeat(36));
    let secret_exclude = format!("# leaked {fake_token}\n.path1-setup\n");
    fs::write(repository.join(".git/info/exclude"), &secret_exclude)
        .expect("write secret info/exclude");
    let secret_export = export_development_context(DevelopmentContextExportRequest {
        project_id: "proj-secret-exclude".to_string(),
        repositories: vec![DevelopmentRepositorySelection {
            workspace_id: "ws-secret".to_string(),
            worktree_id: None,
            worktree_path: repository.clone(),
            role: DevelopmentRepositoryRole::Primary,
        }],
        archive_path: root.join("secret.tar.gz"),
    })
    .expect("export archive with secret in info/exclude");
    crate::managed_context::credential_free::validate_development_archive(
        &secret_export.archive_path,
        "proj-secret-exclude",
        None,
    )
    .expect_err("credential-bearing info/exclude must be refused by admission scan");

    fs::remove_dir_all(root).expect("remove test root");
}

#[test]
fn row285_git_info_exclude_validation_refuses_symlinks_oversize_nul_and_directory_metadata() {
    let root = test_root("row285-info-exclude-validation");

    // 1. Validation helper refuses oversized and NUL-containing excludes.
    let oversized = "a".repeat(MAX_CONTEXT_IGNORE_BYTES as usize + 1);
    validate_optional_info_exclude(Some(&oversized)).expect_err("oversized exclude must fail");
    validate_optional_info_exclude(Some(".path1-setup\0.path1-head\n"))
        .expect_err("NUL-containing exclude must fail");

    // 2. Oversized `.git/info/exclude` on source is refused during export.
    let repo = root.join("repo");
    init_repository(&repo, "README.md", "hello\n");
    fs::write(repo.join(".git/info/exclude"), oversized.as_bytes()).expect("write large exclude");
    let err = export_development_context(DevelopmentContextExportRequest {
        project_id: "proj-oversized".to_string(),
        repositories: vec![DevelopmentRepositorySelection {
            workspace_id: "ws-oversized".to_string(),
            worktree_id: None,
            worktree_path: repo.clone(),
            role: DevelopmentRepositoryRole::Primary,
        }],
        archive_path: root.join("oversized.tar.gz"),
    })
    .expect_err("oversized .git/info/exclude must be refused");
    assert!(err.to_string().contains("info/exclude"), "{err}");

    // 3. Symlinked `.git/info/exclude` on source is refused during export.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside = root.join("outside-exclude");
        fs::write(&outside, ".path1-setup\n").expect("write outside exclude");
        fs::remove_file(repo.join(".git/info/exclude")).expect("remove old exclude");
        symlink(&outside, repo.join(".git/info/exclude")).expect("symlink exclude");
        let err = export_development_context(DevelopmentContextExportRequest {
            project_id: "proj-symlink".to_string(),
            repositories: vec![DevelopmentRepositorySelection {
                workspace_id: "ws-symlink".to_string(),
                worktree_id: None,
                worktree_path: repo.clone(),
                role: DevelopmentRepositoryRole::Primary,
            }],
            archive_path: root.join("symlink.tar.gz"),
        })
        .expect_err("symlinked .git/info/exclude must be refused");
        assert!(err.to_string().contains("symlink"), "{err}");
    }

    // 4. Directory (non-Git) workspace archive tampered to declare `info_exclude` is refused on import.
    let plain_dir = root.join("plain-dir");
    fs::create_dir_all(&plain_dir).expect("create plain dir");
    fs::write(plain_dir.join("notes.txt"), "plain\n").expect("write plain file");
    let plain_export = export_development_context(DevelopmentContextExportRequest {
        project_id: "proj-dir".to_string(),
        repositories: vec![DevelopmentRepositorySelection {
            workspace_id: "ws-dir".to_string(),
            worktree_id: None,
            worktree_path: plain_dir,
            role: DevelopmentRepositoryRole::Primary,
        }],
        archive_path: root.join("dir.tar.gz"),
    })
    .expect("export directory workspace");
    assert_eq!(plain_export.manifest.repositories[0].info_exclude, None);

    let unpacked = root.join("unpacked-dir");
    unpack_archive(&plain_export.archive_path, &unpacked);
    fs::remove_file(unpacked.join("manifest.json")).expect("remove manifest");
    let mut tampered = plain_export.manifest;
    tampered.repositories[0].info_exclude = Some(".path1-setup\n".to_string());
    let tampered_archive = root.join("tampered-dir.tar.gz");
    let tampered_file = private_create_new(&tampered_archive).expect("create tampered archive");
    write_archive(&tampered_archive, tampered_file, &unpacked, &tampered)
        .expect("write tampered archive");
    let err = import_development_context(DevelopmentContextImportRequest {
        archive_path: tampered_archive.clone(),
        expected_archive_sha256: sha256_file(&tampered_archive).expect("hash tampered archive"),
        expected_project_id: tampered.project_id,
        expected_source_repositories: None,
        destination_root: root.join("managed/tampered-dir"),
    })
    .expect_err("directory workspace with info_exclude must be refused on import");
    assert!(
        err.to_string()
            .contains("directory workspace contains Git metadata"),
        "{err}"
    );

    fs::remove_dir_all(root).expect("remove test root");
}
