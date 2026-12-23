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
