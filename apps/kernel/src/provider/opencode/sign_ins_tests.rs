use super::*;
use crate::test_support::{opencode_2, TestTempDir};

struct Home {
    root: TestTempDir,
    environment: BTreeMap<String, String>,
}

impl Home {
    fn new(name: &str) -> Self {
        let root = TestTempDir::new(name);
        let data_home = root.path().join("data");
        std::fs::create_dir_all(data_home.join("opencode")).unwrap();
        let environment =
            BTreeMap::from([("XDG_DATA_HOME".to_string(), data_home.display().to_string())]);
        Self { root, environment }
    }

    fn file(&self) -> PathBuf {
        self.root.path().join("data").join(SIGN_INS_FILE)
    }

    fn key(&self, service: &str) -> Option<String> {
        opencode_sign_ins(&self.environment)?[service]["key"]
            .as_str()
            .map(str::to_string)
    }

    /// What the program itself holds, whatever the file says.
    fn held(&self) -> Vec<(String, String, bool)> {
        let database = self
            .root
            .path()
            .join("data/opencode/stand-in-database.json");
        let held: Vec<Value> = serde_json::from_slice(&std::fs::read(database).unwrap()).unwrap();
        held.iter()
            .map(|entry| {
                (
                    entry["integrationID"].as_str().unwrap().to_string(),
                    entry["value"]["key"].as_str().unwrap().to_string(),
                    entry["active"] == true,
                )
            })
            .collect()
    }

    fn sign_in(&self, service: &str, key: &str) {
        let status = std::process::Command::new(std::env::var("CHARIOX_OPENCODE_BIN").unwrap())
            .args(["store", service, key])
            .envs(&self.environment)
            .status()
            .unwrap();
        assert!(status.success());
    }
}

fn held(service: &str, key: &str, active: bool) -> (String, String, bool) {
    (service.to_string(), key.to_string(), active)
}

#[test]
fn an_account_copy_carries_the_sign_ins_and_the_newest_one_stays_in_use() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let source = Home::new("opencode-sign-ins-source");
    let program = opencode_2::write_program(source.root.path());
    std::env::set_var("CHARIOX_OPENCODE_BIN", &program);

    // A person signs in twice to the same service: the second sign-in is the one in use.
    source.sign_in("opencode-go", "made-up-old");
    source.sign_in("opencode-go", "made-up-new");
    source.sign_in("openai", "made-up-openai");
    refresh_opencode_sign_ins(&source.environment).unwrap();
    assert_eq!(source.key("opencode-go").as_deref(), Some("made-up-new"));
    assert_eq!(source.key("openai").as_deref(), Some("made-up-openai"));

    // The copy is the file alone. OpenCode there knows it only after it was handed over.
    let target = Home::new("opencode-sign-ins-target");
    std::fs::copy(source.file(), target.file()).unwrap();
    hand_over_opencode_sign_ins(&target.environment).unwrap();
    let mut now = target.held();
    now.sort();
    assert_eq!(
        now,
        [
            held("openai", "made-up-openai", true),
            held("opencode-go", "made-up-new", true),
            held("opencode-go", "made-up-old", false),
        ]
    );

    // A file OpenCode has already is not handed over again: no program runs.
    std::env::set_var("CHARIOX_OPENCODE_BIN", target.root.path().join("missing"));
    hand_over_opencode_sign_ins(&target.environment).unwrap();
}

#[test]
fn a_renewed_copy_replaces_the_value_and_a_removed_sign_in_goes() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let home = Home::new("opencode-sign-ins-renewed");
    std::env::set_var(
        "CHARIOX_OPENCODE_BIN",
        opencode_2::write_program(home.root.path()),
    );
    home.sign_in("opencode", "made-up-1");
    home.sign_in("openai", "made-up-openai");
    refresh_opencode_sign_ins(&home.environment).unwrap();

    // The same entry with a new value, and one entry less, as a renewed copy brings it.
    let mut file = entries(&std::fs::read(home.file()).unwrap()).unwrap();
    file.retain(|entry| entry["integrationID"] == "opencode");
    file[0]["value"]["key"] = "made-up-2".into();
    std::fs::write(home.file(), serde_json::to_vec(&file).unwrap()).unwrap();
    // An account check in between must not read the old value back over the new file.
    refresh_opencode_sign_ins(&home.environment).unwrap();
    assert_eq!(home.key("opencode").as_deref(), Some("made-up-2"));
    assert_eq!(home.held(), [held("opencode", "made-up-2", true)]);

    // OpenCode renews a sign-in itself: a copy made now carries the renewed one.
    home.sign_in("opencode", "made-up-3");
    refresh_used_opencode_sign_ins(&home.environment).unwrap();
    assert_eq!(home.key("opencode").as_deref(), Some("made-up-3"));
}

#[test]
fn a_key_for_one_more_service_keeps_the_others() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let home = Home::new("opencode-sign-ins-key");
    std::env::set_var(
        "CHARIOX_OPENCODE_BIN",
        opencode_2::write_program(home.root.path()),
    );
    home.sign_in("opencode-go", "made-up-go");
    add_opencode_key(&home.environment, "opencode", "made-up-go").unwrap();
    let mut now = home.held();
    now.sort();
    assert_eq!(
        now,
        [
            held("opencode", "made-up-go", true),
            held("opencode-go", "made-up-go", true),
        ]
    );
    // The file only its owner can read, and it was never out of step.
    use std::os::unix::fs::PermissionsExt as _;
    let mode = std::fs::metadata(home.file()).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    hand_over_opencode_sign_ins(&home.environment).unwrap();
    assert_eq!(home.key("opencode").as_deref(), Some("made-up-go"));
}

#[test]
fn a_file_that_never_reached_opencode_is_copied_as_it_is() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let home = Home::new("opencode-sign-ins-unused");
    std::env::set_var("CHARIOX_OPENCODE_BIN", home.root.path().join("missing"));
    std::fs::write(home.file(), "[]").unwrap();
    refresh_used_opencode_sign_ins(&home.environment).unwrap();
    assert!(names_no_sign_in(&std::fs::read(home.file()).unwrap()));
    assert!(!names_no_sign_in(b"{}"));
}

#[test]
fn a_renewed_sign_in_stays_in_use_beside_an_older_one_of_the_same_service() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let home = Home::new("opencode-sign-ins-beside");
    std::env::set_var(
        "CHARIOX_OPENCODE_BIN",
        opencode_2::write_program(home.root.path()),
    );
    home.sign_in("openai", "made-up-older");
    home.sign_in("openai", "made-up-in-use");
    refresh_opencode_sign_ins(&home.environment).unwrap();

    // A renewed copy: another entry is in use, the older one is as it was. Its order says nothing.
    let mut file = entries(&std::fs::read(home.file()).unwrap()).unwrap();
    file[0]["id"] = "cred_renewed".into();
    file[0]["value"]["key"] = "made-up-renewed".into();
    file.reverse();
    std::fs::write(home.file(), serde_json::to_vec(&file).unwrap()).unwrap();
    hand_over_opencode_sign_ins(&home.environment).unwrap();
    assert_eq!(
        home.held(),
        [
            held("openai", "made-up-renewed", true),
            held("openai", "made-up-older", false),
        ]
    );
    assert_eq!(home.key("openai").as_deref(), Some("made-up-renewed"));
}

#[test]
fn the_sign_ins_of_a_foreign_home_are_read_without_changing_it() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let home = Home::new("opencode-sign-ins-foreign");
    std::env::set_var(
        "CHARIOX_OPENCODE_BIN",
        opencode_2::write_program(home.root.path()),
    );
    let data_home = home.root.path().join("data");
    assert_eq!(opencode_sign_ins_of_home(&data_home).unwrap(), None);
    assert_eq!(
        opencode_sign_ins_of_home(&home.root.path().join("missing")).unwrap(),
        None
    );

    // A key file OpenCode has not read yet, then the database a sign-in left behind.
    let key_file = data_home.join("opencode/auth.json");
    std::fs::write(
        &key_file,
        r#"{"openai":{"type":"api","key":"made-up-file"}}"#,
    )
    .unwrap();
    let key =
        |contents: Option<Vec<u8>>| entries(&contents.unwrap()).unwrap()[0]["value"]["key"].clone();
    assert_eq!(
        key(opencode_sign_ins_of_home(&data_home).unwrap()),
        "made-up-file"
    );
    assert_eq!(
        std::fs::read_dir(data_home.join("opencode"))
            .unwrap()
            .count(),
        1,
        "the home stays as it was"
    );
    std::fs::remove_file(&key_file).unwrap();
    home.sign_in("openai", "made-up-database");
    assert_eq!(
        key(opencode_sign_ins_of_home(&data_home).unwrap()),
        "made-up-database"
    );
    assert!(!home.file().exists());
}

/// A person signs in while Chariox reads the model list of the account they have just added.
#[test]
fn a_new_account_is_set_up_before_two_programs_start_in_it() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let home = Home::new("opencode-new-account");
    std::env::set_var(
        "CHARIOX_OPENCODE_BIN",
        opencode_2::write_program(home.root.path()),
    );
    hand_over_opencode_sign_ins(&home.environment).unwrap();
    let start = || {
        std::process::Command::new(std::env::var("CHARIOX_OPENCODE_BIN").unwrap())
            .args(["auth", "export", "--standalone"])
            .envs(&home.environment)
            .output()
            .unwrap()
    };
    let (first, second) = std::thread::scope(|scope| {
        let first = scope.spawn(start);
        let second = scope.spawn(start);
        (first.join().unwrap(), second.join().unwrap())
    });
    for started in [first, second] {
        let said = String::from_utf8_lossy(&started.stderr).into_owned();
        assert!(started.status.success(), "{said}");
    }
}

#[test]
fn an_account_check_and_a_first_sign_in_with_an_old_opencode_say_how_to_update() {
    use std::os::unix::fs::PermissionsExt as _;
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let home = Home::new("opencode-sign-ins-old");
    let program = home.root.path().join("opencode-1");
    std::fs::write(
        &program,
        "#!/bin/sh\n[ \"$1\" = --version ] && echo 1.19.6 && exit\necho usage >&2\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::env::set_var("CHARIOX_OPENCODE_BIN", &program);
    for told in [
        refresh_opencode_sign_ins(&home.environment),
        hand_over_opencode_sign_ins(&home.environment),
    ] {
        let told = told.unwrap_err().to_string();
        assert!(
            told.contains("needs OpenCode 2, and this machine has OpenCode 1.19.6. Update it with"),
            "{told}"
        );
    }
}

/// The machine's own OpenCode is version 1; the Project Environment names version 2.
#[test]
fn a_start_sets_the_account_up_with_the_opencode_its_project_names() {
    use std::os::unix::fs::PermissionsExt as _;
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let home = Home::new("opencode-sign-ins-project");
    let old = home.root.path().join("opencode-1");
    std::fs::write(&old, "#!/bin/sh\necho 1.19.6\n").unwrap();
    std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::env::set_var("CHARIOX_OPENCODE_BIN", &old);
    let named = opencode_2::write_program(home.root.path());
    let mut request = crate::provider::LaunchProviderRequest::new(
        "session-1",
        "opencode",
        "opencode",
        "default",
        "openai/gpt-5",
    );
    request.provider_account_env = home.environment.clone();
    request.provider_cli_env = crate::provider::ProviderCliEnvironment::from_variables(&[(
        "CHARIOX_OPENCODE_BIN".into(),
        named.display().to_string(),
    )]);

    let launch = crate::provider::plan_opencode_launch(Some(&request)).unwrap();

    assert_eq!(
        launch.pty_program.as_deref(),
        Some(named.display().to_string().as_str())
    );
    assert!(is_up_to_date(&home.root.path().join("data")));
}
