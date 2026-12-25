use super::*;

#[test]
fn kernel_access_defaults_and_partial_config_round_trip() {
    let config = toml::from_str::<CharioxUserConfig>("").unwrap();
    assert_eq!(config.kernel_access.grant_default_minutes, 480);
    assert_eq!(config.kernel_access.grant_max_minutes, 1440);
    assert_eq!(config.kernel_access.grant_extend_notice_minutes, 5);
    assert_eq!(config.kernel_access.request_timeout_minutes, 10);
    let config = toml::from_str::<CharioxUserConfig>(
        "[kernel_access]\ngrant_default_minutes = 45\nrequest_timeout_minutes = 12",
    )
    .unwrap();
    config.validate().unwrap();
    assert_eq!(config.kernel_access.grant_default_minutes, 45);
    assert_eq!(config.kernel_access.grant_max_minutes, 1440);
    assert_eq!(config.kernel_access.grant_extend_notice_minutes, 5);
    let encoded = toml::to_string(&config).unwrap();
    assert_eq!(
        toml::from_str::<CharioxUserConfig>(&encoded).unwrap(),
        config
    );
}

#[test]
fn kernel_access_config_mutations_validate_and_unset_to_defaults() {
    let mut config = CharioxUserConfig::default();
    for (key, value) in [
        ("grant_default_minutes", 45),
        ("grant_max_minutes", 900),
        ("grant_extend_notice_minutes", 7),
        ("request_timeout_minutes", 12),
    ] {
        let path = format!("kernel_access.{key}");
        config.set_value(&path, value.to_string()).unwrap();
        assert_eq!(
            serde_json::to_value(&config.kernel_access).unwrap()[key],
            value
        );
        config.unset_value(&path).unwrap();
        assert_eq!(config.kernel_access, UserKernelAccessConfig::default());
        for value in ["0", "-1", "bad", "4294967296"] {
            assert!(config.set_value(&path, value.into()).is_err());
            assert_eq!(config.kernel_access, UserKernelAccessConfig::default());
        }
        config = CharioxUserConfig::default();
    }
    for payload in [
        "grant_default_minutes = 1441",
        "grant_max_minutes = 479",
        "grant_max_minutes = 1441",
        "grant_extend_notice_minutes = 480",
        "request_timeout_minutes = 0",
    ] {
        let config =
            toml::from_str::<CharioxUserConfig>(&format!("[kernel_access]\n{payload}")).unwrap();
        assert!(config.validate().is_err(), "{payload}");
    }
}

#[test]
fn kernel_access_rejected_edits_preserve_the_previous_policy() {
    let mut config = CharioxUserConfig::default();
    config
        .set_value("kernel_access.grant_default_minutes", "280".into())
        .unwrap();
    config
        .set_value("kernel_access.grant_max_minutes", "300".into())
        .unwrap();
    let previous = config.kernel_access.clone();
    assert!(config
        .set_value("kernel_access.grant_max_minutes", "200".into())
        .is_err());
    assert_eq!(config.kernel_access, previous);
    assert!(config
        .unset_value("kernel_access.grant_default_minutes")
        .is_err());
    assert_eq!(config.kernel_access, previous);
    assert!(config
        .set_value("kernel_access.unknown", "10".into())
        .is_err());
    assert_eq!(config.kernel_access, previous);
}

#[test]
fn kernel_access_settings_persist_and_are_discoverable() {
    let path = std::env::temp_dir().join(format!(
        "chariox-access-config-{:016x}.toml",
        rand::random::<u64>()
    ));
    let mut config = DaemonConfig::new("daemon", "machine", "tester");
    config.user_config_path = path.clone();
    let schema = DaemonConfig::user_config_schema();
    for (key, value, default) in [
        ("grant_default_minutes", 45, 480),
        ("grant_max_minutes", 900, 1440),
        ("grant_extend_notice_minutes", 7, 5),
        ("request_timeout_minutes", 12, 10),
    ] {
        let key_path = format!("kernel_access.{key}");
        let entry = schema.iter().find(|entry| entry.path == key_path).unwrap();
        assert!(entry.settable && entry.unsettable);
        assert_eq!(entry.effect, "runtime_policy");
        assert_eq!(entry.status, "live");
        config
            .set_user_config_value(&key_path, value.to_string())
            .unwrap();
        let loaded = load_user_config_from_path(&path);
        assert_eq!(
            serde_json::to_value(&loaded.kernel_access).unwrap()[key],
            value
        );
        config.unset_user_config_value(&key_path).unwrap();
        let loaded = load_user_config_from_path(&path);
        assert_eq!(
            serde_json::to_value(&loaded.kernel_access).unwrap()[key],
            default
        );
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn kernel_access_legacy_configs_are_clamped_instead_of_refusing_boot() {
    for (payload, default, max, notice) in [
        // Valid before the 8 h default: only the old maximum was set.
        ("grant_max_minutes = 240", 240, 240, 5),
        // No upper bound existed before the 24 h maximum.
        (
            "grant_default_minutes = 2000\ngrant_max_minutes = 3000\ngrant_extend_notice_minutes = 1800",
            1440,
            1440,
            1439,
        ),
    ] {
        let path = std::env::temp_dir().join(format!(
            "chariox-access-legacy-{:016x}.toml",
            rand::random::<u64>()
        ));
        std::fs::write(&path, format!("[kernel_access]\n{payload}\n")).unwrap();
        let loaded = load_user_config_from_path(&path);
        std::fs::remove_file(path).unwrap();
        loaded.validate().unwrap();
        assert_eq!(
            (
                loaded.kernel_access.grant_default_minutes,
                loaded.kernel_access.grant_max_minutes,
                loaded.kernel_access.grant_extend_notice_minutes,
            ),
            (default, max, notice),
            "{payload}"
        );
    }
}

#[test]
fn standing_holders_are_read_from_the_file_each_time_and_a_malformed_entry_is_ignored_once() {
    let logs = crate::logging::capture::start();
    let dir = std::env::temp_dir().join(format!("standing-{:x}", rand::random::<u64>()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("config.toml");
    assert!(
        read_standing_holders(&path).is_empty(),
        "no file lists nobody"
    );
    let entry = |harness: &str| {
        format!("[[kernel_access.standing_holders]]\nharness = \"{harness}\"\nexecutable = \"/bin/h\"\n")
    };
    fs::write(&path, entry("claude")).unwrap();
    assert_eq!(
        read_standing_holders(&path),
        [StandingHolder {
            harness: "claude".into(),
            executable: "/bin/h".into()
        }]
    );
    let all_entries: String = crate::provider::PROVIDER_IDS
        .iter()
        .map(|id| entry(id))
        .collect();
    fs::write(&path, all_entries).unwrap();
    assert_eq!(
        read_standing_holders(&path)
            .into_iter()
            .map(|holder| holder.harness)
            .collect::<Vec<_>>(),
        crate::provider::PROVIDER_IDS
    );
    fs::write(&path, "").unwrap();
    assert!(
        read_standing_holders(&path).is_empty(),
        "removing the entry takes effect"
    );
    let ignored = |logs: &crate::logging::capture::LogCapture| {
        logs.records()
            .iter()
            .filter(|record| record.contains("standing_holders entries"))
            .count()
    };
    assert_eq!(ignored(&logs), 0);
    fs::write(
        &path,
        format!(
            "[[kernel_access.standing_holders]]\nharness = \"vim\"\nexecutable = \"/bin/h\"\n\n[[kernel_access.standing_holders]]\nexecutable = \"/bin/h\"\n\n{}",
            entry("codex")
        ),
    )
    .unwrap();
    assert_eq!(read_standing_holders(&path).len(), 1);
    assert_eq!(ignored(&logs), 1);
    // A file that no longer parses grants nothing.
    fs::write(&path, "kernel_access = [ malformed").unwrap();
    assert!(read_standing_holders(&path).is_empty());
    // The whole config still loads with entries of any shape.
    let config = toml::from_str::<CharioxUserConfig>(&format!(
        "{}\n[[kernel_access.standing_holders]]\nharness = 7\n",
        entry("claude")
    ))
    .unwrap();
    config.validate().unwrap();
    // No command sets the list.
    let mut config = CharioxUserConfig::default();
    assert!(config
        .set_value("kernel_access.standing_holders", "[]".into())
        .is_err());
    assert!(config
        .unset_value("kernel_access.standing_holders")
        .is_err());
    fs::remove_dir_all(&dir).unwrap();
}

const STANDING_ENTRY: &str =
    "[[kernel_access.standing_holders]]\nharness = \"claude\"\nexecutable = \"/bin/h\"\n";

fn standing_config_in(dir: &std::path::Path) -> DaemonConfig {
    fs::create_dir_all(dir).unwrap();
    let mut config = DaemonConfig::new("daemon", "machine", "tester");
    config.user_config_path = dir.join("config.toml");
    config
}

#[test]
fn a_config_write_keeps_a_standing_holder_added_while_running() {
    let dir = std::env::temp_dir().join(format!("standing-add-{:x}", rand::random::<u64>()));
    let mut config = standing_config_in(&dir);
    config
        .set_user_config_value("ui.multi_agent_response_layout", "columns")
        .unwrap();
    assert!(read_standing_holders(&config.user_config_path).is_empty());
    let payload = fs::read_to_string(&config.user_config_path).unwrap();
    fs::write(
        &config.user_config_path,
        format!("{payload}\n{STANDING_ENTRY}"),
    )
    .unwrap();
    config
        .set_user_config_value("ui.multi_agent_response_layout", "rows")
        .unwrap();
    assert_eq!(read_standing_holders(&config.user_config_path).len(), 1);
    config
        .unset_user_config_value("ui.multi_agent_response_layout")
        .unwrap();
    assert_eq!(read_standing_holders(&config.user_config_path).len(), 1);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_config_write_does_not_bring_back_a_removed_standing_holder() {
    let dir = std::env::temp_dir().join(format!("standing-rm-{:x}", rand::random::<u64>()));
    let path = dir.join("config.toml");
    fs::create_dir_all(&dir).unwrap();
    fs::write(&path, STANDING_ENTRY).unwrap();
    let mut config = standing_config_in(&dir);
    config.user_config = load_user_config_from_path(&path);
    assert_eq!(read_standing_holders(&path).len(), 1);
    fs::write(&path, "").unwrap();
    config
        .set_user_config_value("ui.multi_agent_response_layout", "columns")
        .unwrap();
    assert!(read_standing_holders(&path).is_empty());
    assert!(!fs::read_to_string(&path)
        .unwrap()
        .contains("standing_holders"));
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn standing_holders_stay_out_of_the_client_visible_config() {
    let listed = toml::from_str::<CharioxUserConfig>(STANDING_ENTRY).unwrap();
    assert_eq!(
        serde_json::to_value(&listed).unwrap(),
        serde_json::to_value(CharioxUserConfig::default()).unwrap()
    );
}
