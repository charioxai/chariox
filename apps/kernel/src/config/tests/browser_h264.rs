// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

#[test]
fn h264_is_on_until_the_owner_turns_it_off_and_a_wrong_value_changes_nothing() {
    let mut config = CharioxUserConfig::default();
    assert!(config.browser.h264);
    assert!(
        toml::from_str::<CharioxUserConfig>("version = 1\n[browser]\n")
            .unwrap()
            .browser
            .h264
    );
    config.set_value("browser.h264", "false".into()).unwrap();
    assert!(!config.browser.h264);
    assert!(config.set_value("browser.h264", "vp8".into()).is_err());
    assert!(!config.browser.h264);
    assert_eq!(
        serde_json::to_value(&config).unwrap()["browser"],
        serde_json::json!({"h264": false})
    );
    assert_eq!(
        toml::from_str::<CharioxUserConfig>(&toml::to_string(&config).unwrap()).unwrap(),
        config
    );
    config.unset_value("browser.h264").unwrap();
    assert!(config.browser.h264);
}
