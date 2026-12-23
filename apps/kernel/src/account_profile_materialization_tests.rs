use super::*;

pub(super) struct ProfileFixture {
    pub(super) root: PathBuf,
    registry: ProviderAccountProfileRegistry,
    profile_id: String,
    environment: BTreeMap<String, String>,
}

impl ProfileFixture {
    pub(super) fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "chariox-account-export-{}-{}",
            std::process::id(),
            rand::thread_rng().gen::<u64>()
        ));
        fs::create_dir_all(&root).unwrap();
        let registry = ProviderAccountProfileRegistry::open(root.join("accounts.json")).unwrap();
        let profile = registry
            .create_managed("owner", "opencode", "Work")
            .unwrap();
        let environment = registry
            .resolve_environment("owner", "opencode", &profile.profile_id)
            .unwrap();
        for variable in ["XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_STATE_HOME"] {
            fs::create_dir_all(Path::new(&environment[variable]).join("opencode")).unwrap();
        }
        Self {
            root,
            registry,
            profile_id: profile.profile_id,
            environment,
        }
    }

    fn path(&self, variable: &str, relative: &str) -> PathBuf {
        Path::new(&self.environment[variable]).join(relative)
    }

    fn export(&self) -> Result<ProviderAccountMaterialization, DaemonError> {
        self.registry
            .export_materialization("owner", "opencode", &self.profile_id)
    }
}

impl Drop for ProfileFixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).expect("remove disposable account fixture");
    }
}

#[test]
fn mp08_mp10_claude_account_export_carries_credentials_only() {
    let source = ProfileFixture::new();
    let profile = source
        .registry
        .create_managed("owner", "claude", "Work")
        .unwrap();
    let environment = source
        .registry
        .resolve_environment("owner", "claude", &profile.profile_id)
        .unwrap();
    fs::write(
        Path::new(&environment["CLAUDE_CONFIG_DIR"]).join("settings.json"),
        b"{}",
    )
    .unwrap();

    fs::write(
        Path::new(&environment["CLAUDE_CONFIG_DIR"]).join(".credentials.json"),
        br#"{"claudeAiOauth":{"refreshToken":"fixture-refresh"}}"#,
    )
    .unwrap();
    let exported = source
        .registry
        .export_materialization("owner", "claude", &profile.profile_id)
        .expect("MP-08 / MP-10: only Claude credentials should travel");
    assert_eq!(exported.files.len(), 1);
    assert_eq!(exported.files[0].relative_path, ".credentials.json");
    assert!(!exported
        .files
        .iter()
        .any(|file| file.relative_path == "settings.json"));
}

#[test]
fn claude_deployment_requires_refresh_credentials_before_materialization() {
    let source = ProfileFixture::new();
    let source_home = source.root.join("deployment-home");
    let config_dir = source_home.join(".claude");
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(config_dir.join("settings.json"), b"{}").unwrap();
    let error = source
        .registry
        .materialize_deployment_profile(
            "owner",
            "claude",
            "deployment-claude",
            "Deployment",
            false,
            &source_home,
        )
        .expect_err("settings-only deployment profile must be rejected");
    assert!(error.to_string().contains("no transferable credentials"));

    let credentials = br#"{"claudeAiOauth":{"refreshToken":"fixture-refresh"}}"#;
    fs::write(config_dir.join(".credentials.json"), credentials).unwrap();
    let profile = source
        .registry
        .materialize_deployment_profile(
            "owner",
            "claude",
            "deployment-claude",
            "Deployment",
            false,
            &source_home,
        )
        .expect("refreshable Claude deployment profile should materialize");
    let export = source
        .registry
        .export_materialization("owner", "claude", &profile.profile_id)
        .expect("materialized account should remain transferable");
    assert_eq!(export.files.len(), 1);
    assert_eq!(export.files[0].relative_path, ".credentials.json");
    assert!(!export
        .files
        .iter()
        .any(|file| file.relative_path == "settings.json"));
}

#[test]
fn mp08_mp10_claude_account_export_ignores_large_provider_state() {
    let source = ProfileFixture::new();
    let profile = source
        .registry
        .create_managed("owner", "claude", "Work")
        .unwrap();
    let environment = source
        .registry
        .resolve_environment("owner", "claude", &profile.profile_id)
        .unwrap();
    let config_dir = Path::new(&environment["CLAUDE_CONFIG_DIR"]);
    fs::write(
        config_dir.join(".credentials.json"),
        br#"{"claudeAiOauth":{"refreshToken":"fixture-refresh"}}"#,
    )
    .unwrap();
    // Sparse metadata exercises the ordinary 64 MiB transfer budget without
    // persisting a large fixture. The managed-context budget is only 16 MiB.
    fs::File::create(config_dir.join("stats-cache.json"))
        .unwrap()
        .set_len(17 * 1024 * 1024)
        .unwrap();
    let export = source
        .registry
        .export_materialization("owner", "claude", &profile.profile_id)
        .expect("ordinary Claude state keeps the existing transfer budget");
    assert_eq!(export.files.len(), 1);
    assert_eq!(export.files[0].relative_path, ".credentials.json");
    assert!(!export
        .files
        .iter()
        .any(|file| file.relative_path == "stats-cache.json"));
    let managed = source
        .registry
        .export_managed_context_materialization("owner", "claude", &profile.profile_id)
        .expect("managed context should export only Claude refresh credentials");
    assert_eq!(managed.files.len(), 1);
    assert_eq!(managed.files[0].relative_path, ".credentials.json");
}

#[test]
fn opencode_account_export_is_independent_of_local_session_database_size() {
    let source = ProfileFixture::new();
    fs::write(
        source.path("XDG_DATA_HOME", "opencode/credentials.json"),
        br#"{"fixture":"credential"}"#,
    )
    .unwrap();
    fs::write(
        source.path("XDG_CONFIG_HOME", "opencode/opencode.json"),
        br#"{"model":"openai/test"}"#,
    )
    .unwrap();
    let baseline = source.export().unwrap();
    let database = source.path("XDG_DATA_HOME", "opencode/opencode.db");
    // Sparse: exercise the real size guard without allocating or copying history.
    fs::File::create(&database)
        .unwrap()
        .set_len(3 * 1024 * 1024 * 1024)
        .unwrap();
    let with_history = source
        .export()
        .expect("local history must not prevent account export");
    assert_eq!(with_history.files, baseline.files);
    assert_eq!(
        fs::metadata(database).unwrap().len(),
        3 * 1024 * 1024 * 1024
    );
}

#[test]
fn mp08_mp10_opencode_account_round_trip_carries_credentials_only() {
    let source = ProfileFixture::new();
    fs::write(
        source.path("XDG_DATA_HOME", "opencode/credentials.json"),
        b"fixture-auth",
    )
    .unwrap();
    let config_names = [
        "config",
        "config.json",
        "opencode.json",
        "opencode.jsonc",
        "tui.json",
        "tui.jsonc",
    ];
    for name in config_names {
        fs::write(
            source.path("XDG_CONFIG_HOME", &format!("opencode/{name}")),
            name,
        )
        .unwrap();
    }
    fs::File::create(source.path("XDG_STATE_HOME", "opencode/prompt-history.jsonl"))
        .unwrap()
        .set_len(128 * 1024 * 1024)
        .unwrap();
    let dependencies = source.path("XDG_CONFIG_HOME", "opencode/node_modules");
    fs::create_dir_all(&dependencies).unwrap();
    fs::File::create(dependencies.join("generated-package"))
        .unwrap()
        .set_len(128 * 1024 * 1024)
        .unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("missing-platform-executable", dependencies.join("bin-link"))
        .unwrap();

    let materialization = source.export().unwrap();
    let paths: Vec<_> = materialization
        .files
        .iter()
        .map(|file| file.relative_path.as_str())
        .collect();
    assert_eq!(paths, ["data/opencode/credentials.json"]);
    let worker =
        ProviderAccountProfileRegistry::open(source.root.join("worker/accounts.json")).unwrap();
    let imported = worker
        .materialize_replica("owner", &materialization)
        .unwrap();
    let environment = worker
        .resolve_environment("owner", "opencode", &imported.profile_id)
        .unwrap();
    assert_eq!(
        fs::read(Path::new(&environment["XDG_DATA_HOME"]).join("opencode/credentials.json"))
            .unwrap(),
        b"fixture-auth"
    );
    for name in config_names {
        assert!(!Path::new(&environment["XDG_CONFIG_HOME"])
            .join("opencode")
            .join(name)
            .exists());
    }
    assert!(!Path::new(&environment["XDG_STATE_HOME"])
        .join("opencode/prompt-history.jsonl")
        .exists());
    assert!(!Path::new(&environment["XDG_CONFIG_HOME"])
        .join("opencode/node_modules")
        .exists());
}

#[test]
fn opencode_portable_files_still_obey_the_transfer_size_limit() {
    {
        let (variable, relative) = ("XDG_DATA_HOME", "opencode/credentials.json");
        let source = ProfileFixture::new();
        fs::File::create(source.path(variable, relative))
            .unwrap()
            .set_len(65 * 1024 * 1024)
            .unwrap();
        assert!(source
            .export()
            .unwrap_err()
            .to_string()
            .contains("safety limit"));
    }
}

#[test]
fn opencode_account_refresh_preserves_worker_history_and_open_files() {
    let source = ProfileFixture::new();
    let source_auth = source.path("XDG_DATA_HOME", "opencode/credentials.json");
    fs::write(&source_auth, b"old-fixture-auth").unwrap();
    let worker =
        ProviderAccountProfileRegistry::open(source.root.join("worker/accounts.json")).unwrap();
    let imported = worker
        .materialize_replica("owner", &source.export().unwrap())
        .unwrap();
    let environment = worker
        .resolve_environment("owner", "opencode", &imported.profile_id)
        .unwrap();
    let data = Path::new(&environment["XDG_DATA_HOME"]).join("opencode");
    let history_root = Path::new(&environment["XDG_STATE_HOME"]).join("opencode");
    fs::create_dir_all(&history_root).unwrap();
    let history = history_root.join("prompt-history.jsonl");
    fs::write(&history, b"worker-owned-history\n").unwrap();
    let database = data.join("opencode.db");
    let mut open_database = fs::File::create(&database).unwrap();
    open_database.set_len(3 * 1024 * 1024 * 1024).unwrap();
    #[cfg(unix)]
    let open_data_directory = fs::File::open(&data).unwrap();

    fs::write(source_auth, b"new-fixture-auth").unwrap();
    worker
        .materialize_replica("owner", &source.export().unwrap())
        .unwrap();

    assert_eq!(
        fs::read(data.join("credentials.json")).unwrap(),
        b"new-fixture-auth"
    );
    assert_eq!(
        fs::read(history).expect("refresh must preserve worker prompt history"),
        b"worker-owned-history\n"
    );
    assert_eq!(
        fs::metadata(&database)
            .expect("refresh must preserve the worker database")
            .len(),
        3 * 1024 * 1024 * 1024
    );
    open_database.write_all(b"live-worker-write").unwrap();
    let mut prefix = [0; 17];
    fs::File::open(database)
        .unwrap()
        .read_exact(&mut prefix)
        .unwrap();
    assert_eq!(&prefix, b"live-worker-write");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(
            open_data_directory.metadata().unwrap().ino(),
            fs::metadata(data).unwrap().ino(),
            "refresh must not swap directories used by a running provider"
        );
    }
}

#[cfg(unix)]
#[test]
fn opencode_export_rejects_symlinked_portable_files_and_roots() {
    for relative in ["opencode/credentials.json", "opencode"] {
        let source = ProfileFixture::new();
        let path = source.path("XDG_DATA_HOME", relative);
        let outside = source.root.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("auth.json"), b"not-portable").unwrap();
        let target = if relative == "opencode" {
            fs::remove_dir(&path).unwrap();
            outside
        } else {
            outside.join("auth.json")
        };
        std::os::unix::fs::symlink(target, path).unwrap();
        assert!(source.export().is_err());
    }
}

#[test]
fn opencode_account_refresh_removes_revoked_portable_files_but_keeps_history() {
    let source = ProfileFixture::new();
    let auth = source.path("XDG_DATA_HOME", "opencode/credentials.json");
    let config = source.path("XDG_CONFIG_HOME", "opencode/opencode.json");
    fs::write(&auth, b"fixture-auth").unwrap();
    fs::write(&config, b"fixture-provider-config").unwrap();
    let worker =
        ProviderAccountProfileRegistry::open(source.root.join("worker/accounts.json")).unwrap();
    let imported = worker
        .materialize_replica("owner", &source.export().unwrap())
        .unwrap();
    let environment = worker
        .resolve_environment("owner", "opencode", &imported.profile_id)
        .unwrap();
    let data = Path::new(&environment["XDG_DATA_HOME"]).join("opencode");
    fs::write(data.join("opencode.db"), b"worker-history").unwrap();
    fs::remove_file(auth).unwrap();
    fs::remove_file(config).unwrap();

    worker
        .materialize_replica("owner", &source.export().unwrap())
        .unwrap();

    assert!(
        !data.join("credentials.json").exists(),
        "revoked source credentials must not survive on the worker"
    );
    assert!(!Path::new(&environment["XDG_CONFIG_HOME"])
        .join("opencode/opencode.json")
        .exists());
    assert_eq!(
        fs::read(data.join("opencode.db")).unwrap(),
        b"worker-history"
    );
}

#[test]
fn opencode_account_refresh_rolls_back_files_after_registry_commit_failure() {
    let source = ProfileFixture::new();
    let auth = source.path("XDG_DATA_HOME", "opencode/credentials.json");
    fs::write(&auth, b"old-fixture-auth").unwrap();
    let worker =
        ProviderAccountProfileRegistry::open(source.root.join("worker/accounts.json")).unwrap();
    let imported = worker
        .materialize_replica("owner", &source.export().unwrap())
        .unwrap();
    let environment = worker
        .resolve_environment("owner", "opencode", &imported.profile_id)
        .unwrap();
    let data = Path::new(&environment["XDG_DATA_HOME"]).join("opencode");
    fs::write(data.join("opencode.db"), b"worker-history").unwrap();
    fs::write(auth, b"new-fixture-auth").unwrap();
    let update = source.export().unwrap();
    FAIL_ACCOUNT_PROFILE_REGISTRY_PARENT_SYNC_ONCE.with(|fail| fail.set(true));

    assert!(worker.materialize_replica("owner", &update).is_err());

    assert_eq!(
        fs::read(data.join("credentials.json")).unwrap(),
        b"old-fixture-auth"
    );
    assert_eq!(
        fs::read(data.join("opencode.db")).unwrap(),
        b"worker-history"
    );
    let reopened =
        ProviderAccountProfileRegistry::open(source.root.join("worker/accounts.json")).unwrap();
    assert!(reopened
        .get("owner", "opencode", &imported.profile_id)
        .is_ok());
    reopened.materialize_replica("owner", &update).unwrap();
    assert_eq!(
        fs::read(data.join("credentials.json")).unwrap(),
        b"new-fixture-auth"
    );
}

#[test]
fn a_home_claude_replica_defers_its_account_check_to_the_home_launch_credential() {
    // The home keeps a setup-token Claude account in its vault and supplies it
    // to every launch of the lease, so the worker's replica never carries it.
    let home = ProfileFixture::new();
    let account = home
        .registry
        .create_managed("owner", "claude", "Setup token")
        .unwrap();
    let materialization = home
        .registry
        .export_materialization("owner", "claude", &account.profile_id)
        .unwrap();
    let worker = ProfileFixture::new();
    let replica = worker
        .registry
        .materialize_replica("owner", &materialization)
        .unwrap();
    worker
        .registry
        .require_authenticated(
            "owner",
            "claude",
            &replica.profile_id,
            None,
            "submit prompt",
        )
        .expect("a home Claude replica waits for the home launch credential");

    let local = worker
        .registry
        .create_managed("owner", "claude", "Local")
        .unwrap();
    assert!(worker
        .registry
        .require_authenticated("owner", "claude", &local.profile_id, None, "submit prompt")
        .is_err());
}

#[test]
fn opencode_auth_store_without_services_counts_as_signed_out() {
    let source = ProfileFixture::new();
    let auth = source.path("XDG_DATA_HOME", "opencode/credentials.json");
    // No file at all: signed out.
    assert!(source.export().unwrap().is_credentialless_opencode());
    assert!(source
        .registry
        .opencode_profile_has_no_credentials("owner", &source.profile_id)
        .unwrap());
    // An empty native store has no connected service: the same as no file.
    for empty in ["[]", " [\n]\n"] {
        fs::write(&auth, empty).unwrap();
        let exported = source.export().unwrap();
        assert_eq!(exported.files.len(), 1, "the empty store is still exported");
        assert!(exported.is_credentialless_opencode(), "{empty:?}");
        assert!(source
            .registry
            .opencode_profile_has_no_credentials("owner", &source.profile_id)
            .unwrap());
    }
    // A real login, or a store that is not plainly empty, keeps its validation.
    for held in [
        br#"[{"id":"cred_opencode","integrationID":"opencode","value":{"type":"key","key":"synthetic-key"}}]"#.as_slice(),
        b"not json".as_slice(),
        b"{}".as_slice(),
        b"null".as_slice(),
    ] {
        fs::write(&auth, held).unwrap();
        assert!(
            !source.export().unwrap().is_credentialless_opencode(),
            "{}",
            String::from_utf8_lossy(held)
        );
        assert!(!source
            .registry
            .opencode_profile_has_no_credentials("owner", &source.profile_id)
            .unwrap());
    }
}

#[test]
fn a_claude_export_never_reads_the_registry_twice_while_a_writer_waits() {
    // Row 813: the export held its read guard and read the registry again. Once a writer queued
    // between the two reads, std's writer-preferring RwLock parked the export, the writer and
    // every later reader for good, and the kernel froze.
    let fixture = ProfileFixture::new();
    let profile = fixture
        .registry
        .create_managed("owner", "claude", "Work")
        .unwrap();
    let environment = fixture
        .registry
        .resolve_environment("owner", "claude", &profile.profile_id)
        .unwrap();
    fs::write(
        Path::new(&environment["CLAUDE_CONFIG_DIR"]).join(".credentials.json"),
        br#"{"claudeAiOauth":{"refreshToken":"fixture-refresh"}}"#,
    )
    .unwrap();
    let registry =
        Arc::new(ProviderAccountProfileRegistry::open(fixture.root.join("accounts.json")).unwrap());
    let (done, finished) = std::sync::mpsc::channel();
    {
        let registry = Arc::clone(&registry);
        let profile_id = profile.profile_id.clone();
        std::thread::spawn(move || {
            let held = Arc::clone(&registry);
            // While the export holds its first read guard, a writer starts and this waits until
            // it is queued: with a writer waiting, no new read guard is handed out.
            WHILE_REGISTRY_READ_HELD.with(|hook| {
                hook.replace(Some(Box::new(move || {
                    let writer = Arc::clone(&held);
                    std::thread::spawn(move || drop(writer.write_document().unwrap()));
                    while held.document.try_read().is_ok() {
                        std::thread::yield_now();
                    }
                })))
            });
            let exported = registry
                .export_materialization("owner", "claude", &profile_id)
                .map(drop);
            let _ = done.send(exported);
        });
    }
    let exported = finished
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("a Claude export froze behind a writer queued during its registry read");
    exported.unwrap();
}
