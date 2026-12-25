use super::registry::{registry, REGISTRY_JSON};
use super::token_value::{fits, TokenType};
use super::*;
use crate::person_doc::Entry;
use serde_json::{json, Map, Value};

fn entry(path: &str, value: Value, ms: u64, replica: &str) -> Entry {
    Entry::parse(&json!({"by": "you", "op": "set", "path": path, "stamp": {"ms": ms, "n": 0, "r": replica}, "value": value})).unwrap()
}

fn tokens(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

/// A value with Cloud's verdict on it: `registry.json`'s `value_checks`, which only the tests read.
#[derive(serde::Deserialize)]
struct ValueCheck {
    #[serde(rename = "type")]
    kind: TokenType,
    value: String,
    fits: bool,
}

#[test]
fn the_kernel_check_gives_every_verdict_cloud_s_check_gave() {
    let registry: Value = serde_json::from_str(REGISTRY_JSON).unwrap();
    let checks: Vec<ValueCheck> = serde_json::from_value(registry["value_checks"].clone()).unwrap();
    assert!(checks.len() > 40);
    for check in &checks {
        assert_eq!(
            fits(check.kind, &check.value),
            check.fits,
            "{} {:?}",
            check.kind.as_str(),
            check.value
        );
    }
}

#[test]
fn the_registry_copy_names_its_default_and_reset_themes_among_the_built_in_ones() {
    let registry = registry();
    assert_eq!(registry.themes.len(), 10);
    assert_eq!(registry.built_in("opal-light").unwrap().base, Base::Light);
    assert_eq!(registry.built_in("opal-dark").unwrap().base, Base::Dark);
    for id in [
        &registry.default_theme,
        &registry.reset.light,
        &registry.reset.dark,
    ] {
        assert!(registry.built_in(id).is_some(), "{id}");
    }
    assert_eq!(
        registry.built_in(&registry.reset.dark).unwrap().base,
        Base::Dark
    );
    assert!(registry
        .tokens
        .iter()
        .all(|token| !token.description.is_empty()));
}

#[test]
fn a_wrong_value_is_refused_naming_its_token_and_type_and_an_unknown_token_by_name() {
    let refused = check_tokens(
        &tokens(json!({"accent": "12px", "ui-text": "url(x)", "sparkle": "#fff", "pane-keyword": "#123456"})),
        true,
    )
    .unwrap_err();
    assert_eq!(
        refused,
        [
            "tokens: \"accent\" must be a colour; \"12px\" is not.",
            "tokens: \"sparkle\" is not a token.",
            "tokens: \"ui-text\" must be a length; \"url(x)\" is not.",
        ]
    );
    assert!(check_tokens(&tokens(json!({"accent": null})), false).is_err());
    assert_eq!(
        check_tokens(&tokens(json!({"accent": null})), true).unwrap(),
        [("accent".to_owned(), Value::Null)]
    );
}

#[test]
fn set_overrides_the_active_theme_and_names_an_unknown_theme() {
    let copy = HeldCopy::new(&[entry(
        "appearance.active",
        json!("nord"),
        10,
        "aaaaaaaaaaaaaaaa",
    )]);
    let writes = plan_set(
        &copy,
        None,
        Some(&tokens(json!({"accent": "#00ff00"}))),
        None,
    )
    .unwrap();
    assert_eq!(
        writes,
        [Write {
            path: "appearance.overrides.nord.accent".into(),
            value: json!("#00ff00")
        }]
    );
    let refused = plan_set(&copy, Some("sparkly"), None, None).unwrap_err();
    assert!(
        refused[0].starts_with("theme: \"sparkly\" is neither a built-in theme (original, "),
        "{refused:?}"
    );
    let layout: LayoutChange = serde_json::from_value(json!({"desktop": {"dock": true}})).unwrap();
    assert!(plan_set(&copy, None, None, Some(&layout)).is_err());
}

#[test]
fn entries_of_a_change_are_stamped_after_every_stamp_the_copy_holds() {
    let copy = HeldCopy::new(&[entry(
        "appearance.active",
        json!("nord"),
        5_000,
        "aaaaaaaaaaaaaaaa",
    )]);
    let changes = copy.changes(vec![
        Write {
            path: "appearance.active".into(),
            value: json!("nord"),
        },
        Write {
            path: "appearance.overrides.nord.accent".into(),
            value: json!("#f00"),
        },
        Write {
            path: "appearance.overrides.nord.ink".into(),
            value: json!("#000"),
        },
    ]);
    assert_eq!(changes.len(), 2, "writing the value held changes nothing");
    let entries = copy
        .entries_for(&changes, "bbbbbbbbbbbbbbbb", 1_000, "painter")
        .unwrap();
    assert_eq!(entries[0].stamp().ms, 5_000);
    assert!(
        entries[0].stamp() > copy.entries()[0].stamp() && entries[1].stamp() > entries[0].stamp()
    );
    assert_eq!(entries[1].by(), "painter");
}

#[test]
fn reset_makes_the_default_of_the_active_theme_s_base_active_and_clears_its_overrides_only() {
    let replica = "aaaaaaaaaaaaaaaa";
    let copy = HeldCopy::new(&[
        entry("appearance.active", json!("dracula"), 1, replica),
        entry(
            "appearance.overrides.catppuccin-mocha.accent",
            json!("#f00"),
            2,
            replica,
        ),
        entry(
            "appearance.overrides.dracula.accent",
            json!("#0f0"),
            3,
            replica,
        ),
        entry("themes.mine.base", json!("dark"), 4, replica),
    ]);
    let (base, writes) = plan_reset(&copy, None);
    assert_eq!(base, Base::Dark);
    assert_eq!(
        writes,
        [
            Write {
                path: "appearance.active".into(),
                value: json!("catppuccin-mocha")
            },
            Write {
                path: "appearance.overrides.catppuccin-mocha.accent".into(),
                value: Value::Null
            },
        ]
    );
    assert_eq!(
        plan_reset(&copy, Some(Base::Light)).1[0].value,
        json!("original")
    );
}

#[test]
fn undo_writes_back_what_the_change_replaced_unless_the_path_changed_since() {
    let replica = "aaaaaaaaaaaaaaaa";
    let before = HeldCopy::new(&[entry(
        "appearance.overrides.original.accent",
        json!("#111"),
        1,
        replica,
    )]);
    let last = LastChange {
        writes: before.changes(vec![
            Write {
                path: "appearance.overrides.original.accent".into(),
                value: json!("#222"),
            },
            Write {
                path: "appearance.overrides.original.ink".into(),
                value: json!("#333"),
            },
        ]),
    };
    let after = HeldCopy::new(&[
        entry(
            "appearance.overrides.original.accent",
            json!("#222"),
            2,
            replica,
        ),
        entry(
            "appearance.overrides.original.ink",
            json!("#333"),
            3,
            replica,
        ),
        entry(
            "appearance.overrides.original.ink",
            json!("#444"),
            4,
            "cccccccccccccccc",
        ),
    ]);
    let (writes, kept) = plan_undo(&after, &last);
    assert_eq!(
        writes,
        [Write {
            path: "appearance.overrides.original.accent".into(),
            value: json!("#111")
        }]
    );
    assert_eq!(kept, ["appearance.overrides.original.ink"]);
}
