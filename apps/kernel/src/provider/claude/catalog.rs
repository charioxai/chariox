//! Claude provider catalog projection.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::PathBuf;

use crate::provider::{
    OpenCodeProviderCatalog, OpenCodeProviderInfo, OpenCodeProviderModel, ProviderModelServiceTier,
};

use super::launch_args::normalized_claude_model;
use super::resolve_claude_executable;

pub(crate) const CLAUDE_HEADLESS_PROVIDER_ID: &str = "claude-headless";
pub(crate) const CLAUDE_PRINT_PROVIDER_ID: &str = "claude-p";

// Offline mirror of the official Claude Code model names (2.1.296).
// The live catalog below replaces this with the installed harness's picker.
const CLAUDE_KNOWN_MODELS: &[(&str, &str)] = &[
    ("claude-haiku-4-5", "Haiku 4.5"),
    ("claude-haiku-5-5", "Haiku 5.5"),
    ("claude-sonnet-4-6", "Sonnet 4.6"),
    ("claude-sonnet-5", "Sonnet 5"),
    ("claude-sonnet-5-5", "Sonnet 5.5"),
    ("claude-opus-4-7", "Opus 4.7"),
    ("claude-opus-4-8", "Opus 4.8"),
    ("claude-opus-5-5", "Opus 5.5"),
    ("claude-fable-5", "Fable 5"),
    ("claude-fable-5-1", "Fable 5.1"),
];

// The names `--model` takes for the newest model of each family, as the official picker lists them.
const CLAUDE_KNOWN_ALIASES: &[(&str, &str)] = &[
    ("haiku", "claude-haiku-5-5"),
    ("sonnet", "claude-sonnet-5-5"),
    ("opus", "claude-opus-5-5"),
    ("fable", "claude-fable-5-1"),
];

pub fn claude_provider_catalog() -> OpenCodeProviderCatalog {
    let mut models = BTreeMap::new();
    for (id, name) in claude_catalog_model_entries() {
        models.insert(id.clone(), claude_model(&id, &name));
    }
    for (alias, id) in CLAUDE_KNOWN_ALIASES {
        if let Some(model) = models.get_mut(*id) {
            model.aliases.push((*alias).to_string());
        }
    }
    let providers = [
        (CLAUDE_HEADLESS_PROVIDER_ID, "Claude interactive"),
        (CLAUDE_PRINT_PROVIDER_ID, "Claude"),
    ];
    let connected = if resolve_claude_executable().is_ok() {
        providers.iter().map(|(id, _)| (*id).to_string()).collect()
    } else {
        Vec::new()
    };
    OpenCodeProviderCatalog {
        all: providers
            .iter()
            .map(|(id, name)| OpenCodeProviderInfo {
                id: (*id).to_string(),
                name: (*name).to_string(),
                remote_machine_aliases: Vec::new(),
                models: models.clone(),
            })
            .collect(),
        default: providers
            .iter()
            .map(|(id, _)| ((*id).to_string(), "claude-sonnet-5-5".to_string()))
            .collect(),
        connected,
    }
}

/// Cached variant of Claude's native model catalog probe keyed on executable
/// revision and profile config/credential stamps under `state_root`.
#[cfg(test)]
pub(crate) fn claude_provider_catalog_cached(
    state_root: &std::path::Path,
    owner_user_id: &str,
    account_profile: &str,
    environment: &BTreeMap<String, String>,
) -> OpenCodeProviderCatalog {
    claude_provider_catalog_cached_with_max_age(
        state_root,
        owner_user_id,
        account_profile,
        environment,
        None,
    )
}

pub(crate) fn claude_provider_catalog_cached_with_max_age(
    state_root: &std::path::Path,
    owner_user_id: &str,
    account_profile: &str,
    environment: &BTreeMap<String, String>,
    max_age: Option<std::time::Duration>,
) -> OpenCodeProviderCatalog {
    let fallback = claude_provider_catalog();
    if crate::shutdown::cancelled() {
        return fallback;
    }
    let Ok(executable) = resolve_claude_executable() else {
        return fallback;
    };
    match super::catalog_cache::load_or_probe_claude_catalog_with_max_age(
        state_root,
        &executable,
        owner_user_id,
        account_profile,
        environment,
        max_age,
        || {
            super::usage_probe::probe_claude_models(&executable, environment)
                .ok()
                .and_then(|models| catalog_from_native_models(&models))
        },
    ) {
        Some(catalog) => catalog,
        None => {
            if !crate::shutdown::cancelled() {
                crate::logging::warn_with_fields(
                    "daemon.provider.claude",
                    "Native model metadata unavailable; using the offline native model list",
                    serde_json::json!({}),
                );
            }
            fallback
        }
    }
}

/// Returns the stored Claude catalog (memory/disk cache, or offline fallback) without
/// spawning `claude`. The boolean is `true` only when a fresh fingerprint-matched cache hit.
pub(crate) fn claude_provider_catalog_stored(
    state_root: &std::path::Path,
    owner_user_id: &str,
    account_profile: &str,
    environment: &BTreeMap<String, String>,
) -> (OpenCodeProviderCatalog, bool) {
    let fallback = claude_provider_catalog();
    let Ok(executable) = resolve_claude_executable() else {
        return (fallback, false);
    };
    super::catalog_cache::load_stored_claude_catalog(
        state_root,
        &executable,
        owner_user_id,
        account_profile,
        environment,
    )
    .unwrap_or((fallback, false))
}

fn catalog_from_native_models(value: &serde_json::Value) -> Option<OpenCodeProviderCatalog> {
    let mut models = BTreeMap::new();
    let mut default = None;
    for option in value.as_array()? {
        let native_value = option.get("value").and_then(serde_json::Value::as_str)?;
        let id = option
            .get("resolvedModel")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(native_value);
        if !is_supported_claude_model_ref(id) {
            continue;
        }
        if native_value == "default" {
            default = Some(id.to_string());
            continue;
        }
        let name = format_claude_model_name(
            id,
            option
                .get("displayName")
                .and_then(serde_json::Value::as_str),
        );
        let mut model = claude_model(id, &name);
        model.variants = option
            .get("supportedEffortLevels")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .map(|effort| (effort.to_string(), serde_json::json!({})))
            .collect();
        if option
            .get("supportsFastMode")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
        {
            model.service_tiers = vec![ProviderModelServiceTier {
                id: "fast".to_string(),
                name: "Fast".to_string(),
                description: "Faster responses".to_string(),
            }];
        } else {
            model.service_tiers.clear();
        }
        // The picker names a model by the value `--model` takes (`sonnet`) and by the id it
        // resolves to; two picker rows can resolve to one id, and keep both names and capabilities.
        let known: &mut OpenCodeProviderModel = models
            .entry(id.to_string())
            .and_modify(|existing: &mut OpenCodeProviderModel| {
                if !existing.name.chars().any(|ch| ch.is_ascii_digit())
                    && model.name.chars().any(|ch| ch.is_ascii_digit())
                {
                    existing.name = model.name.clone();
                }
                for tier in &model.service_tiers {
                    if !existing
                        .service_tiers
                        .iter()
                        .any(|known_tier| known_tier.id == tier.id)
                    {
                        existing.service_tiers.push(tier.clone());
                    }
                }
            })
            .or_insert(model);
        if native_value != id && !known.aliases.iter().any(|alias| alias == native_value) {
            known.aliases.push(native_value.to_string());
        }
    }
    if models.is_empty() {
        return None;
    }
    let default = default
        .filter(|id| models.contains_key(id))
        .unwrap_or_else(|| {
            models
                .keys()
                .next()
                .expect("nonempty native models")
                .clone()
        });
    let mut catalog = claude_provider_catalog();
    for provider in &mut catalog.all {
        provider.models = models.clone();
        catalog.default.insert(provider.id.clone(), default.clone());
    }
    Some(catalog)
}

fn claude_catalog_model_entries() -> Vec<(String, String)> {
    let mut entries = CLAUDE_KNOWN_MODELS
        .iter()
        .map(|(id, name)| ((*id).to_string(), (*name).to_string()))
        .collect::<Vec<_>>();
    for (id, name) in claude_config_model_entries() {
        if !entries.iter().any(|(existing, _)| existing == &id) {
            entries.push((id, name));
        }
    }
    entries
}

fn claude_config_model_entries() -> Vec<(String, String)> {
    let Some(path) = claude_config_path() else {
        return Vec::new();
    };
    let Ok(contents) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&contents) else {
        return Vec::new();
    };

    let mut entries = Vec::new();
    collect_claude_model_options(value.get("additionalModelOptionsCache"), &mut entries);
    collect_claude_model_cost_keys(value.get("additionalModelCostsCache"), &mut entries);
    entries
}

fn claude_config_path() -> Option<PathBuf> {
    env::var_os("CHARIOX_CLAUDE_CONFIG")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".claude.json")))
}

fn collect_claude_model_options(
    value: Option<&serde_json::Value>,
    entries: &mut Vec<(String, String)>,
) {
    match value {
        Some(serde_json::Value::Array(items)) => {
            for item in items {
                match item {
                    serde_json::Value::String(id) => push_claude_model_entry(entries, id, None),
                    serde_json::Value::Object(map) => {
                        let id = ["model", "id", "value"]
                            .iter()
                            .find_map(|key| map.get(*key).and_then(|value| value.as_str()));
                        let name = ["displayName", "display_name", "label", "name"]
                            .iter()
                            .find_map(|key| map.get(*key).and_then(|value| value.as_str()));
                        if let Some(id) = id {
                            push_claude_model_entry(entries, id, name);
                        }
                    }
                    _ => {}
                }
            }
        }
        Some(serde_json::Value::Object(map)) => {
            for (id, metadata) in map {
                let name = metadata.as_object().and_then(|metadata| {
                    ["displayName", "display_name", "label", "name"]
                        .iter()
                        .find_map(|key| metadata.get(*key).and_then(|value| value.as_str()))
                });
                push_claude_model_entry(entries, id, name);
            }
        }
        _ => {}
    }
}

fn collect_claude_model_cost_keys(
    value: Option<&serde_json::Value>,
    entries: &mut Vec<(String, String)>,
) {
    if let Some(serde_json::Value::Object(map)) = value {
        for id in map.keys() {
            push_claude_model_entry(entries, id, None);
        }
    }
}

fn push_claude_model_entry(entries: &mut Vec<(String, String)>, id: &str, name: Option<&str>) {
    let id = normalized_claude_model(id);
    if !is_supported_claude_model_ref(&id) || entries.iter().any(|(existing, _)| existing == &id) {
        return;
    }
    let name = format_claude_model_name(&id, name);
    entries.push((id, name));
}

fn format_claude_model_name(id: &str, raw_name: Option<&str>) -> String {
    if let Some(raw) = raw_name.map(str::trim).filter(|name| !name.is_empty()) {
        let stripped = strip_claude_prefix(raw);
        if !stripped.is_empty() && !is_raw_claude_model_slug(stripped) {
            return stripped.to_string();
        }
    }
    format_claude_model_id(id)
}

fn strip_claude_prefix(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.len() > 7 && trimmed[..7].eq_ignore_ascii_case("claude ") {
        trimmed[7..].trim()
    } else {
        trimmed
    }
}

fn is_raw_claude_model_slug(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("claude-")
        || (name.contains('-')
            && name.chars().all(|ch| {
                ch.is_ascii_lowercase()
                    || ch.is_ascii_digit()
                    || matches!(ch, '-' | '.' | '_' | '[' | ']')
            }))
}

fn capitalize_word(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => format!(
            "{}{}",
            first.to_ascii_uppercase(),
            chars.as_str().to_ascii_lowercase()
        ),
        None => String::new(),
    }
}

fn is_all_digits(token: &str) -> bool {
    !token.is_empty() && token.bytes().all(|byte| byte.is_ascii_digit())
}

fn is_all_alpha(token: &str) -> bool {
    !token.is_empty() && token.bytes().all(|byte| byte.is_ascii_alphabetic())
}

fn format_claude_model_id(id: &str) -> String {
    let trimmed = id.trim();
    let (base, context_suffix) = match trimmed
        .strip_suffix(']')
        .and_then(|rest| rest.rsplit_once('['))
    {
        Some((prefix, ctx))
            if !ctx.is_empty() && ctx.bytes().all(|byte| byte.is_ascii_alphanumeric()) =>
        {
            (prefix, format!(" ({})", ctx.to_ascii_uppercase()))
        }
        _ => (trimmed, String::new()),
    };
    let rest = if base.len() > 7 && base[..7].eq_ignore_ascii_case("claude-") {
        &base[7..]
    } else {
        base
    };
    let mut tokens: Vec<&str> = rest.split('-').filter(|token| !token.is_empty()).collect();
    if tokens
        .last()
        .is_some_and(|token| token.len() == 8 && is_all_digits(token))
    {
        tokens.pop();
    }
    let formatted = match tokens.as_slice() {
        [family, major] if is_all_alpha(family) && is_all_digits(major) => {
            format!("{} {}", capitalize_word(family), major)
        }
        [family, major, minor]
            if is_all_alpha(family) && is_all_digits(major) && is_all_digits(minor) =>
        {
            format!("{} {}.{}", capitalize_word(family), major, minor)
        }
        [major, minor, family]
            if is_all_digits(major) && is_all_digits(minor) && is_all_alpha(family) =>
        {
            format!("{} {}.{}", capitalize_word(family), major, minor)
        }
        [major, family] if is_all_digits(major) && is_all_alpha(family) => {
            format!("{} {}", capitalize_word(family), major)
        }
        _ if !tokens.is_empty() => tokens
            .iter()
            .map(|token| {
                if is_all_digits(token) {
                    (*token).to_string()
                } else {
                    capitalize_word(token)
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
        _ => return trimmed.to_string(),
    };
    format!("{formatted}{context_suffix}")
}

fn is_supported_claude_model_ref(id: &str) -> bool {
    id.starts_with("claude-")
}

fn claude_model(id: &str, name: &str) -> OpenCodeProviderModel {
    OpenCodeProviderModel {
        id: id.to_string(),
        name: name.to_string(),
        status: "available".to_string(),
        aliases: Vec::new(),
        limit: None,
        variants: BTreeMap::from([
            ("low".to_string(), serde_json::json!({ "name": "Low" })),
            (
                "medium".to_string(),
                serde_json::json!({ "name": "Medium" }),
            ),
            ("high".to_string(), serde_json::json!({ "name": "High" })),
            (
                "xhigh".to_string(),
                serde_json::json!({ "name": "Extra High" }),
            ),
            ("max".to_string(), serde_json::json!({ "name": "Max" })),
        ]),
        service_tiers: if id == "claude-opus-5-5" {
            vec![ProviderModelServiceTier {
                id: "fast".to_string(),
                name: "Fast".to_string(),
                description: "Faster responses".to_string(),
            }]
        } else {
            Vec::new()
        },
        default_service_tier: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_uses_native_concrete_ids_and_names() {
        let catalog = claude_provider_catalog();
        for provider in catalog.all {
            assert_eq!(provider.models["claude-haiku-5-5"].name, "Haiku 5.5");
            assert_eq!(provider.models["claude-sonnet-5-5"].name, "Sonnet 5.5");
            for alias in ["haiku", "sonnet", "opus", "fable"] {
                assert!(!provider.models.contains_key(alias));
            }
            assert!(provider
                .models
                .values()
                .all(|model| !model.name.contains("(latest)")));
        }
    }

    #[test]
    fn the_offline_list_names_each_family_alias_so_a_named_alias_resolves_without_the_picker() {
        let catalog = claude_provider_catalog();
        for provider in catalog.all {
            for (alias, id) in CLAUDE_KNOWN_ALIASES {
                assert_eq!(provider.models[*id].aliases, [*alias], "{alias}");
            }
        }
    }

    #[test]
    fn unknown_model_without_native_display_name_gets_plain_name() {
        let mut entries = Vec::new();
        push_claude_model_entry(&mut entries, "claude-future-7-2", None);
        push_claude_model_entry(&mut entries, "claude-fable-5", Some("Claude Fable 5"));
        push_claude_model_entry(&mut entries, "claude-fable-5-1[1m]", None);
        assert_eq!(
            entries,
            [
                ("claude-future-7-2".into(), "Future 7.2".into()),
                ("claude-fable-5".into(), "Fable 5".into()),
                ("claude-fable-5-1[1m]".into(), "Fable 5.1 (1M)".into()),
            ]
        );
    }

    #[test]
    fn claude_provider_headers_omit_cli_flags_and_internal_jargon() {
        let catalog = claude_provider_catalog();
        let names = catalog
            .all
            .iter()
            .map(|provider| (provider.id.as_str(), provider.name.as_str()))
            .collect::<BTreeMap<_, _>>();
        assert_eq!(names["claude-p"], "Claude");
        assert_eq!(names["claude-headless"], "Claude interactive");
        for name in names.values() {
            assert!(!name.contains("-p"), "provider name leaked -p: {name}");
            assert!(
                !name.to_ascii_lowercase().contains("headless"),
                "provider name leaked headless: {name}"
            );
        }
        let claude_descriptor = crate::provider::descriptors::CLAUDE;
        let backend_labels = claude_descriptor
            .backends
            .iter()
            .map(|backend| (backend.id, backend.label))
            .collect::<BTreeMap<_, _>>();
        assert_eq!(backend_labels["claude-p"], "Claude");
        assert_eq!(backend_labels["claude-headless"], "Claude interactive");
    }

    #[test]
    fn native_picker_normalizes_uneven_claude_names_into_one_plain_style() {
        let value = serde_json::json!([
            {"value":"claude-fable-5", "resolvedModel":"claude-fable-5", "displayName":"Claude Fable 5"},
            {"value":"claude-fable-5-1", "resolvedModel":"claude-fable-5-1", "displayName":"Fable 5.1"},
            {"value":"claude-sonnet-5", "resolvedModel":"claude-sonnet-5", "displayName":"Claude Sonnet 5"},
            {"value":"claude-sonnet-5-5", "resolvedModel":"claude-sonnet-5-5", "displayName":"Sonnet 5.5"},
            {"value":"claude-haiku-4-5", "resolvedModel":"claude-haiku-4-5", "displayName":"claude-haiku-4-5"},
            {"value":"opus", "resolvedModel":"claude-opus-5-5", "displayName":"Opus"},
            {"value":"claude-opus-5-5", "resolvedModel":"claude-opus-5-5", "displayName":"Claude Opus 5.5"}
        ]);
        let catalog = catalog_from_native_models(&value).unwrap();
        for provider in catalog.all {
            assert_eq!(provider.models["claude-fable-5"].name, "Fable 5");
            assert_eq!(provider.models["claude-fable-5-1"].name, "Fable 5.1");
            assert_eq!(provider.models["claude-sonnet-5"].name, "Sonnet 5");
            assert_eq!(provider.models["claude-sonnet-5-5"].name, "Sonnet 5.5");
            assert_eq!(provider.models["claude-haiku-4-5"].name, "Haiku 4.5");
            assert_eq!(provider.models["claude-opus-5-5"].name, "Opus 5.5");
        }
    }

    #[test]
    fn native_picker_resolves_aliases_and_preserves_names_and_efforts() {
        let value = serde_json::json!([
            {"value":"default", "resolvedModel":"claude-opus-5-5", "displayName":"Default (recommended)"},
            {"value":"opus", "resolvedModel":"claude-opus-5-5", "displayName":"Opus", "supportedEffortLevels":["low","max"], "supportsFastMode": true},
            {"value":"haiku", "resolvedModel":"claude-haiku-5-5", "displayName":"Haiku", "supportedEffortLevels":["low"]}
        ]);
        let catalog = catalog_from_native_models(&value).unwrap();
        assert_eq!(catalog.default["claude-p"], "claude-opus-5-5");
        for provider in catalog.all {
            assert_eq!(provider.models.len(), 2);
            assert_eq!(provider.models["claude-opus-5-5"].name, "Opus");
            assert_eq!(provider.models["claude-opus-5-5"].aliases, ["opus"]);
            assert_eq!(provider.models["claude-opus-5-5"].service_tiers.len(), 1);
            assert_eq!(
                provider.models["claude-opus-5-5"].service_tiers[0].id,
                "fast"
            );
            assert_eq!(provider.models["claude-haiku-5-5"].aliases, ["haiku"]);
            assert!(provider.models["claude-haiku-5-5"].service_tiers.is_empty());
            assert_eq!(
                provider.models["claude-haiku-5-5"]
                    .variants
                    .keys()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
                ["low"]
            );
        }
        assert!(catalog_from_native_models(&serde_json::json!([
            {"value":"haiku", "displayName":"Haiku"}
        ]))
        .is_none());
    }

    // MP-08 / MP-10 / MP-11: a model that executes through the official CLI
    // must also be selectable by both web and TUI through the shared catalog.
    #[test]
    fn catalog_offers_validated_haiku_5_5_in_both_claude_modes() {
        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestWorktree::new("claude-model-catalog");
        let config = root.path().join("model-cache.json");
        std::fs::write(&config, "{}").unwrap();
        std::env::set_var("CHARIOX_CLAUDE_CONFIG", &config);
        let catalog = claude_provider_catalog();
        std::env::remove_var("CHARIOX_CLAUDE_CONFIG");
        for provider in ["claude-p", "claude-headless"] {
            let endpoint = catalog
                .all
                .iter()
                .find(|entry| entry.id == provider)
                .unwrap();
            let model = endpoint
                .models
                .get("claude-haiku-5-5")
                .expect("real Claude Haiku 5.5 must remain available after a model switch");
            assert_eq!(model.name, "Haiku 5.5");
        }
    }

    #[test]
    fn native_picker_merges_fast_mode_across_alias_orderings() {
        let fast_second = serde_json::json!([
            {"value":"opus", "resolvedModel":"claude-opus-5-5", "displayName":"Opus", "supportedEffortLevels":["high"]},
            {"value":"claude-opus-5-5", "resolvedModel":"claude-opus-5-5", "displayName":"Opus 5.5", "supportedEffortLevels":["high"], "supportsFastMode": true}
        ]);
        let fast_first = serde_json::json!([
            {"value":"claude-opus-5-5", "resolvedModel":"claude-opus-5-5", "displayName":"Opus 5.5", "supportedEffortLevels":["high"], "supportsFastMode": true},
            {"value":"opus", "resolvedModel":"claude-opus-5-5", "displayName":"Opus", "supportedEffortLevels":["high"]}
        ]);
        for payload in [fast_second, fast_first] {
            let catalog = catalog_from_native_models(&payload).unwrap();
            for provider in catalog.all {
                let opus = &provider.models["claude-opus-5-5"];
                assert_eq!(opus.service_tiers.len(), 1);
                assert_eq!(opus.service_tiers[0].id, "fast");
                assert!(opus.aliases.iter().any(|alias| alias == "opus"));
            }
        }
    }

    #[test]
    fn catalog_includes_current_claude_models() {
        let catalog = claude_provider_catalog();
        for provider in catalog.all {
            assert!(provider.models.contains_key("claude-fable-5-1"));
            assert!(provider.models.contains_key("claude-haiku-4-5"));
            assert!(provider.models.contains_key("claude-sonnet-5"));
            assert!(provider.models.contains_key("claude-opus-4-8"));
            assert!(provider.models.contains_key("claude-fable-5"));
        }
    }
}
